# Sumi Phase 6 (Services, Namespaces, Drivers) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The kernel starts init from an initial ramdisk; init starts a namespace service and a supervisor tree from a config file; a device manager hands each driver exactly its device; PS/2 keyboard and mouse and a virtio disk work through user-space drivers; every event loop waits on one port; services charge client state to the client's job. Nothing a program does through the new calls panics, stalls or leaks the kernel.

**Architecture:**
- **Milestone A (Tasks 1–7), kernel:**
  - ports, `wait_async` and signal packets; wait sets retired;
  - timer objects;
  - quotas, charged memory objects, and queued messages charged to the channel's creator;
  - the phase 6 follow-ups (W^X across mappings, root-job kill, duplicate spawn names) and `job_usage`;
  - ACPI MADT, the I/O APIC, the hardware authority, interrupt and I/O port objects;
  - MMIO objects, PCI configuration access, DMA objects with quarantine;
  - the ustar ramdisk as a Limine module, and init loaded from it.
- **Milestone B (Tasks 8–14), services:**
  - the user heap, the call helper and the wire protocols;
  - the config grammar and the supervisor state machine (host-only);
  - the namespace tree and `ma`;
  - `mizu` (init) and `bunchin`, with the services boot test;
  - the device manager `fudebako` with the PS/2 driver, then the virtio-blk driver;
  - the demo, the full self-test, a soak and the documents.
- Logic lives in host-tested `crates/sumi-*` libraries; programs in `user/` are thin event loops over one port.
- The phase runs start to finish without the owner. Every decision is in the spec or here.

**Tech Stack:** Rust 1.98 stable (no nightly). Existing crates only (`x86_64` 0.15.5, `spin` 0.12, `linked_list_allocator` 0.10 — now also used by `sumi-rt`), plus `sumi-abi`, `sumi-elf`, `sumi-rt` and the new `sumi-acpi`, `sumi-initrd`, `sumi-proto`, `sumi-config`, `sumi-supervise`, `sumi-ns`, `sumi-ps2`, `sumi-virtio`. QEMU q35, `-smp 4`, multi-threaded TCG, with a virtio-blk disk.

**Spec:** `docs/superpowers/specs/2026-12-06-sumi-services-design.md`. Also read:
- the "Phase 6: services" section of `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` as it stands after phase 5's merge;
- `docs/superpowers/specs/2026-12-06-sumi-smp-threads-design.md` and `docs/superpowers/plans/2026-12-06-sumi-phase5-smp-threads.md`, for the rules and names this phase builds on (absolute deadlines, `deadline_after`, `sumi_rt::sync::Mutex`, thread handles, `JobLimits` with `threads` and `max_priority`);
- `docs/superpowers/specs/2026-12-06-security-ipc-design.md`, for the phase 4 rules.

## Global Constraints

All Global Constraints of `2026-12-06-sumi-foundations.md`, `2026-12-06-sumi-phase4-ipc.md` and `2026-12-06-sumi-phase5-smp-threads.md` still apply. In short: MIT; Rust 1.98, no nightly; x86_64 only, CPU code under `kernel/src/arch/x86_64`; Limine; the test exit codes; no ambient authority; rights only shrink; out of memory is an error and never a panic on a user-reachable path; everything is charged to a job; SIP; ruling R12 (every struct copied to user memory comes from a zeroed byte image, size pinned by a host layout test); absolute deadlines (`0` polls, `WAIT_FOREVER`); waits never keep an object open; an address-space lock is never taken with interrupts off; no last reference to a `Process`, `End`, `MemoryObject` or `Thread` is dropped under a spinning lock; the phase 5 lock order.

**Phase 6 additions:**
- **The kernel resolves no paths and parses no configuration.** Its only parsers are `sumi-acpi` (MADT) and `sumi-initrd` (ustar).
- **Posting a packet never allocates, never blocks and never fails.** It runs wherever `wake_all` runs, interrupt handlers and the timer tick included.
- **Every decoder of untrusted bytes** (`sumi-acpi`, `sumi-initrd`, `sumi-proto`, `sumi-config`, `sumi-ps2`) returns an error on bad input and never panics, indexes out of bounds or loops without bound. Each has a seeded random-input host test (10 000 inputs).
- **User services are single-threaded event loops over one port** (`mizu`, `ma`, `bunchin`, `fudebako`, `i8042`, `virtio-blk`).
- **Logic in `crates/sumi-*` with host tests; `user/` programs only wire it to system calls.**
- **Program names** (provisional, `docs/names.md`): `mizu` (init), `ma` (namespace), `bunchin` (supervisor), `fudebako` (device manager); drivers `i8042`, `virtio-blk`; demo `devdemo`; test service `selftest`. Directory, package, binary and log tag use these names.
- **Pre-flight (before Task 1):** read the "Phase 6" section of the follow-ups file after phase 5's merge, and phase 5's actual syscall numbers and `sumi-rt` names. If phase 5 ended at a number other than 37, start this phase at the next free number and keep the order below. Every item phase 5 moved to phase 6 is either done in the task that touches its code (say so in that task's commit) or moved on in Task 14 with a reason.
- **Constants** (`sumi-abi` unless marked):

| Name | Value | Name | Value |
|---|---|---|---|
| `SIG_SIGNALED` | 16 | `Error::Busy` | −12 |
| `rights::HARDWARE` | 1 << 11 | `rights::ALL` | (1 << 12) − 1 |
| `PACKET_SIGNAL` | 1 | `PACKET_USER` | 2 |
| `IRQ_ISA` | 0 | `IRQ_MSI` | 1 |
| `PORT_RIGHTS` | `READ\|WRITE\|WAIT\|DUPLICATE\|TRANSFER` | `TIMER_RIGHTS` | `WAIT\|WRITE\|DUPLICATE\|TRANSFER` |
| `IRQ_RIGHTS` | `WAIT\|WRITE\|TRANSFER` | `IOPORT_RIGHTS` | `READ\|WRITE\|TRANSFER` |
| `MMIO_RIGHTS` | `READ\|WRITE\|MAP\|TRANSFER` | `DMA_RIGHTS` | `WRITE\|DUPLICATE\|TRANSFER` |
| `QUOTA_RIGHTS` | `READ\|WRITE\|DUPLICATE\|TRANSFER` | `HARDWARE_AUTHORITY_RIGHTS` | `HARDWARE\|DUPLICATE\|TRANSFER` |
| `DEVICE_VECTOR_FIRST` (kernel) | 0x50 | `DEVICE_VECTOR_LAST` (kernel) | 0xBF |
| `HEAP_BASE` (`sumi-rt`) | 0x0000_1000_0000_0000 | `VM_BASE` (`sumi-rt`) | 0x0000_2000_0000_0000 |
| `HEAP_CHUNK` (`sumi-rt`) | 65 536 | `PATH_MAX` (`sumi-proto`) | 1024 |
| `NAME_MAX` (`sumi-proto`) | 255 | `EXIT_ESCALATE` (`sumi-supervise`) | 3 |
| `OBSERVERS_PER_HANDLE` (kernel) | 64 | `MAX_CLIENT_CONNECTIONS` (`ma`) | 3072 |
| `CONNECTIONS_PER_PID` (`sumi-rt::serve`, `ma`) | 64 | `BLK_MAX_CLIENTS` (`virtio-blk`) | 8 |

- **Kernel-owned resources** (refused with `AccessDenied`): ISA lines 0, 2, 4; ports 0x20–0x21, 0xA0–0xA1, 0x40–0x43, 0xF4–0xF7, 0x3F8–0x3FF, 0xCF8–0xCFF; physical memory in Limine entries of kind usable, bootloader-reclaimable, executable-and-modules, ACPI reclaimable, ACPI NVS, framebuffer; the local APIC page; every I/O APIC page.
- **New syscalls:**

| Name | No. | Args → result |
|---|---|---|
| `SYS_PORT_CREATE` | 38 | → port |
| `SYS_PORT_WAIT` | 39 | port, deadline_ns, out: *mut Packet → 0 |
| `SYS_PORT_QUEUE` | 40 | port, packet: *const Packet → 0 |
| `SYS_WAIT_ASYNC` | 41 | h, signals, port, key → 0 |
| `SYS_TIMER_CREATE` | 42 | → timer |
| `SYS_TIMER_SET` | 43 | timer, deadline_ns → 0 |
| `SYS_TIMER_CANCEL` | 44 | timer → 0 |
| `SYS_IRQ_CREATE` | 45 | hw, kind, number, out_msi: *mut MsiInfo → irq |
| `SYS_IRQ_ACK` | 46 | irq → count |
| `SYS_IOPORT_CREATE` | 47 | hw, base, count → io |
| `SYS_IOPORT_READ` | 48 | io, port, width → value |
| `SYS_IOPORT_WRITE` | 49 | io, port, width, value → 0 |
| `SYS_MMIO_CREATE` | 50 | hw, phys, size → memory object |
| `SYS_PCI_CONFIG_READ` | 51 | hw, bdf, offset, width → value |
| `SYS_PCI_CONFIG_WRITE` | 52 | hw, bdf, offset, width, value → 0 |
| `SYS_DMA_CREATE` | 53 | hw, bdf → dma |
| `SYS_DMA_PIN` | 54 | dma, vmo, out: *mut u64, max → pages |
| `SYS_DMA_UNPIN` | 55 | dma, vmo → 0 |
| `SYS_QUOTA_CREATE` | 56 | max_pages → quota |
| `SYS_QUOTA_USED` | 57 | quota → pages |
| `SYS_VMO_CREATE_CHARGED` | 58 | quota, size → memory object |
| `SYS_JOB_USAGE` | 59 | job, out: *mut JobLimits → 0 |

- **Removed:** `SYS_WAITSET_CREATE`..`SYS_WAITSET_WAIT` (10–13) return `BadSyscall` and are never reused; `WaitResult` and `WAITSET_MAX` go.
- **Structs** (each with a host layout test): `Packet { key: u64, kind: u32, reserved: u32, data: [u64; 4] }` 48 bytes; `MsiInfo { address: u64, data: u32, reserved: u32 }` 16 bytes.
- **Protocols** (`sumi-proto`): a 16-byte header `{ txid: u32, ordinal: u32, status: i32, flags: u32 }`, little-endian; events carry `txid` 0. Ordinals:

| Protocol | Ordinals |
|---|---|
| directory | `OPEN` 1, `READ_DIR` 2, `DERIVE` 3, `BIND` 4, `UNBIND` 5, `BIND_SCOPE` 6, `ON_OPEN` 0x100 (event) |
| file | `STAT` 0x10, `READ` 0x11, `GET_VMO` 0x12 |
| input | `EVENTS` 0x200 (event) |
| block | `GET_INFO` 0x300, `ATTACH_VMO` 0x301, `DETACH_VMO` 0x302, `READ` 0x303, `WRITE` 0x304, `FLUSH` 0x305 |
| device | `DEVICE_INFO` 0x400 (event) |
| devices control | `LIST` 0x500, `RESTART` 0x501 |
| echo | `ECHO` 0x600 |
| test keeper (`selftest` only) | `KEEP` 0x700, `HOW_MUCH` 0x701 |

  Status codes: 0 ok; kernel `Error` codes −1..−12; `NOT_FOUND` −100, `NOT_DIR` −101, `UNSUPPORTED` −102, `UNAVAILABLE` −103, `BAD_PATH` −104, `IO` −105, `BAD_MESSAGE` −106, `BUSY` −107. Node kinds: `DIR` 1, `FILE` 2, `SERVICE` 3, `REMOTE` 4. Open flags: `NODE` 1.
- **QEMU** (all modes, `xtask/src/qemu.rs`): adds `-drive if=none,id=disk0,format=raw,file=target/sumi/disk.img -device virtio-blk-pci,drive=disk0,disable-legacy=on,addr=0x3` (so the disk is always `00:03.0`), and attaches the ESP as `-device ide-hd,drive=<the ESP drive>,bootindex=0` so OVMF keeps booting from it with a second disk present. Verify the boot once; if OVMF needs another form, keep the ESP first in the boot order by whatever works and say so in the commit. xtask writes `disk.img` fresh before every test boot (4 MiB; sector n begins with the bytes `SUMI` and `n` as a little-endian `u32`, the rest zero) and creates it if missing for `run`.
- **Test programs** live in `user/testprogs/src/bin/<name>.rs`; ktest-embedded ones are registered as in phase 4/5 (`TEST_<NAME>_ELF`). Programs for a ramdisk are listed in `xtask/src/user.rs` with their ramdisk path. Every test is bounded in iterations or time; time assertions allow for TCG.
- **Boot checks match log lines, not raw text:** xtask strips ANSI codes, splits each serial line into its tag (the first word) and message, and matches (tag, substring) pairs; an empty tag matches any. Only kernel lines carry a status word (`ok`, `error`…); user lines never do, so no check expects one. Every boot check fails on the kernel's `PANIC` line. A supervisor process is tagged with its node name (`apps`, `tests`, `flaky`).
- **Queued channel messages are charged to the job that created the channel** (spec §7.4; Task 3 changes the phase 4 rule).
- **Phase 5's commit-point rule on the new calls:** when writing the output faults, `port_wait` puts the packet back at the head of the queue, `irq_create` drops the new object, `dma_pin` undoes the pin; each then returns `Fault`.

## Review Focus

1. **An interrupt that arrives after `irq_ack` but before the next `wait_async`** must still produce a packet when the driver re-arms. Test: `irq_between_ack_and_rearm` (Task 5).
2. **A handle closed (or moved away) while its signal packet sits unread in a port** must take the packet with it: `port_wait` never reports a handle that no longer names its object. Test: `close_removes_queued_packet` (Task 1).
3. **A driver that dies with DMA in flight** must have its device's bus mastering turned off before any pinned frame is freed, and a restarted driver must work. Tests: `dma_quarantine_order` (Task 6) and the boot check `blk_driver_restart_mid_io` (Task 13).
4. **Malformed or hostile directory-protocol messages to `ma`** (truncated headers, unknown ordinals, lengths past the buffer, `..`, missing or extra handles, binding without a scope) must get an error reply or a closed server end, and `ma` must keep serving everyone else. Tests: `ns_hostile_requests` (host, Task 10) and `ma_survives_garbage` (Task 10).
5. **A service that crashes at start, over and over,** must be restarted with growing delays, given up on at its cap, and leave nothing behind in its job each time. Test: the boot checks `crashy_backoff_and_give_up` and "no `still holds` line" (Task 11).

---

## Milestone A: Kernel

### Task 1: Ports, `wait_async` and signal packets; wait sets retired

**Files:**
- Create: `kernel/src/object/port.rs`, `kernel/src/user/syscalls/port.rs`, `user/testprogs/src/bin/port_rules.rs`
- Modify: `kernel/src/object/{mod.rs,wait.rs,handle.rs,channel.rs}`, `kernel/src/user/{process.rs,mod.rs}`, `kernel/src/user/syscalls/{mod.rs,channel.rs,process.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `user/testprogs/src/bin/wait_rules.rs` (and every other user of wait sets), `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-abi`): `SYS_PORT_CREATE..=SYS_WAIT_ASYNC` (38–41) with full docs (errors in order, as the existing ones); `Packet` with `to_bytes`/`from_bytes`; `PACKET_SIGNAL`, `PACKET_USER`, `PORT_RIGHTS`. The `SYS_WAITSET_*` constants, `WaitResult` and `WAITSET_MAX` are deleted; a comment records that 10–13 are retired.
- Produces (kernel):
  - `port::Port` (shared as `Arc<Port>`, `Object::Port`): an `IrqSpinLock`ed FIFO of packet links and a `WaiterList`; `SIG_READABLE` while non-empty.
  - `Port::queue_user(&Arc<Port>, job: &Arc<Job>, p: Packet) -> Result<(), Error>` (charges `PACKET_BYTES` to `job` until read or the port dies);
  - `Port::wait(&self, deadline: u64) -> Result<Packet, Error>` through `sched::block_on`, holding the port weakly with the phase 5 handle re-check (`BadHandle` when closed).
  - `wait::Observer`: `{ owner: Weak<Process>, handle: Handle, key: u64, signals: u32, port: Weak<Port>, state: Armed | Posted, packet: PacketLink, charge: Charge }`, heap-allocated by `wait_async` and linked into the object's new `ObserverList` (kept next to its `WaiterList`, one per waitable object). It stays on that list, armed or posted, until consumed or cancelled. At most `OBSERVERS_PER_HANDLE` live observations per (process, handle) (`NoMemory`). `wait_async` on a port is `WrongType`.
  - **Lock order** (write it into `wait.rs`'s module doc): handle table → observer list → port → waiter list; an object's own state lock is never held while taking any of them.
  - `ObserverList::notify(&self, asserted: u32)`: for each armed observation whose `signals & asserted != 0`, mark it posted and link its embedded packet into its port (or cancel it if the port is gone). Called wherever `wake_all` is called, after the object's lock is released. Never allocates.
  - `port_wait` takes the packet under the port lock, copies it out, then unlinks its observation from the object's list (freeing it and its charge) after dropping the port lock. If the copy to user memory faults, the packet goes back to the head of the queue and the call returns `Fault`.
  - `wait::observe(object: &Object, owner, handle, signals, port, key, job) -> Result<(), Error>`: link first, then check the signals (posting at once if asserted).
  - `wait::cancel_observers(object: &Object, owner_pid: u64, handle: Handle)`: unlinks that handle's observations and **removes their packets from their ports if still queued**. `HandleTable::remove` (close), the move out in `channel_write`, and spawn's move of bootstrap handles all call it.
  - Wait sets (`WaitSet`, `Object::WaitSet`, their syscalls and ktests) are deleted. Their rulings (R15, R17) move to the `wait.rs` module doc as the rules of observations.
- Produces (`sumi-rt`): `port_create() -> Result<Handle, Error>`, `port_wait(port, deadline_ns) -> Result<Packet, Error>`, `port_queue(port, &Packet)`, `wait_async(h, signals, port, key)`; the waitset wrappers go.

- [ ] **Step 0: Pre-flight.** Read the follow-ups "Phase 6" section and phase 5's final ABI (see Global Constraints). Note any renumbering in the commit message.
- [ ] **Step 1: Write the failing tests.**
  - Host: `Packet` is 48 bytes, `to_bytes` writes zero padding; the new constants.
  - `port_rules` (ring 3, exits 0 iff all hold):
    - three `port_queue`d packets come back in order with `kind == PACKET_USER` and their data;
    - `port_wait(p, deadline_after(20_000_000))` on an empty port is `TimedOut`, and `clock_get()` is past the deadline;
    - `wait_async(end, SIG_READABLE, p, 7)` posts nothing until the peer writes; after one write exactly one packet arrives with `key 7`, `data[0] == SIG_READABLE`, `data[1] & SIG_READABLE != 0`, `data[2] > 0`; a second write posts nothing (one-shot); re-arming while readable posts at once;
    - `signals == 0` is `Invalid`; a debug-log handle is `WrongType`, and so is a port (`wait_async(p2, SIG_READABLE, p, 1)`), while `wait_one(p2, SIG_READABLE, 0)` on a port holding a packet succeeds; a port duplicated with `READ` only is `AccessDenied` for `wait_async`, one with `WRITE` only is `AccessDenied` for `port_wait`;
    - `wait_async` on a process handle with `SIG_EXITED` posts when `exit_zero` ends;
    - **Review Focus 2**, `close_removes_queued_packet`: arm on `end`, let the peer write (packet queued), close `end`, then `port_wait(p, 0)` is `TimedOut`. Same with `end` moved into another channel instead of closed;
    - `syscall(10)` returns `BadSyscall`;
    - `port_wait(p, 0, 0x10 as *mut Packet)` with a packet queued is `Fault`, and the next `port_wait` with a good pointer returns that packet;
    - 64 `wait_async` on one channel end succeed and the 65th is `NoMemory`; after the peer writes and one packet is consumed, one more `wait_async` succeeds.
  - `ktest!(port_wait_many_threads)`: four kernel threads wait on one port; 400 user packets with keys 1..=400 are queued; the keys received sum to 80 200 and none repeats.
  - `ktest!(many_observers_one_port)`: 1000 channel pairs observed on one port with distinct keys; writing to all gives exactly 1000 distinct packets. Usage returns to the start after everything is closed.
  - `ktest!(dead_port_frees_observations)`: 100 observations on a port, close the port, then trigger the objects; the job's usage returns to the start.
  - `ktest!(close_port_while_waiting)`: a thread in `port_wait` gets `BadHandle` when another closes the port handle.
  - `ktest!(user_packet_charged)`: usage rises by `PACKET_BYTES` per queued user packet and falls after each read.
  - `wait_rules` loses its wait-set section; everything else in it still passes.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (missing calls).
- [ ] **Step 3: Implement** as in Interfaces. Keep the phase 4 rule "link, then check" for observations; take the port lock inside the object's notify path only after the object lock is dropped.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: ports and wait_async; wait sets retired`).

### Task 2: Timer objects

**Files:**
- Create: `kernel/src/object/timer.rs`, `user/testprogs/src/bin/timer_rules.rs`
- Modify: `kernel/src/sched/timer.rs` (object nodes), `kernel/src/object/{mod.rs,wait.rs}`, `kernel/src/user/syscalls/{mod.rs,port.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`

**Interfaces:**
- Produces (`sumi-abi`): `SYS_TIMER_CREATE`, `SYS_TIMER_SET`, `SYS_TIMER_CANCEL` (42–44), `SIG_SIGNALED`, `TIMER_RIGHTS`.
- Produces (kernel): `timer::Timer` (`Object::Timer(Arc<Timer>)`): `set(&Arc<Timer>, deadline)`, `cancel(&self)`, signals `SIG_SIGNALED` while fired. The per-core timer queue of phase 5 holds only a weak link to it (a `Weak<Timer>`, or a raw node that `Drop` unlinks), never a strong one; `Drop` of the last handle unlinks it. `set` and `cancel` bump a `generation: u64`, and the queue entry records the generation it was armed with. The tick's `expire` moves fired entries out under the queue lock, then, with no queue lock held, asserts the signal and calls `wake_all` + `notify` for each timer still alive whose generation matches. A past deadline asserts at once.
- Produces (`sumi-rt`): `timer_create`, `timer_set(t, deadline_ns)`, `timer_cancel(t)`.

- [ ] **Step 1: Write the failing tests.** `timer_rules` (ring 3):
  - `timer_set(t, deadline_after(20 ms))`, then `wait_one(t, SIG_SIGNALED, WAIT_FOREVER)` returns and `clock_get() >=` the deadline; the signal stays asserted (a second `wait_one` with deadline 0 succeeds);
  - re-arming clears it (`wait_one(.., 0)` is `TimedOut`); `timer_cancel` then waiting 50 ms is `TimedOut`;
  - a deadline in the past asserts at once;
  - through a port: 50 timers with deadlines `now + i × 2 ms` all post a packet (50 distinct keys within 2 s), and each packet's `data[2]` is ≥ its timer's deadline (order is not checked);
  - a handle duplicated with `WAIT` only is `AccessDenied` for `timer_set`.
  - `ktest!(closed_armed_timer_unlinks)`: arm a timer 1 s ahead and close its last handle; the core's timer queue is empty and the job's usage is back to the start.
  - `ktest!(stale_fire_ignored)`: arm a timer, take its entry out as the tick would, `set` it again 1 s ahead, then deliver the stale fire: `SIG_SIGNALED` stays clear.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: timer objects`).

### Task 3: Quotas, charged memory objects, messages charged to the channel's creator

**Files:**
- Create: `kernel/src/object/quota.rs`, `user/testprogs/src/bin/quota_rules.rs`
- Modify: `kernel/src/object/{mod.rs,memory.rs,job.rs,channel.rs}`, `kernel/src/user/syscalls/{mod.rs,memory.rs,channel.rs}`, `crates/sumi-abi/src/lib.rs` (also the `SYS_CHANNEL_WRITE` doc), `user/sumi-rt/src/lib.rs`, and the phase 4 tests that assert the writer pays for its messages (find them with `grep -rn charge kernel/src user/testprogs`)

**Interfaces:**
- Produces (`sumi-abi`): `SYS_QUOTA_CREATE`, `SYS_QUOTA_USED`, `SYS_VMO_CREATE_CHARGED` (56–58), `QUOTA_RIGHTS`.
- Produces (kernel):
  - `quota::Quota { job: Arc<Job>, max_pages: u64, used: AtomicU64 }` (`Object::Quota(Arc<Quota>)`), charged `QUOTA_BYTES` to the caller's job at creation.
  - `MemoryObject::create_charged(quota: &Arc<Quota>, size: u64) -> Result<Arc<MemoryObject>, Error>`: reserves `pages` in `used` by compare-and-swap (`NoMemory` if over `max_pages`), then charges frames and `VMO_BYTES + list_bytes` to `quota.job` (`Invalid` if that job is killed). The object keeps a `QuotaPages(Arc<Quota>, pages)` whose `Drop` gives the pages back.
  - **Spec §7.4:** a channel charges every queued message (bytes and handle slots, as phase 4 counted them) to the job that created the channel (the one its core is already charged to), whichever end writes; `channel_write` is `NoMemory` when that job is short. The charge is released when the message is read or the channel dies.
- Produces (`sumi-rt`): `quota_create(max_pages)`, `quota_used(q) -> Result<u64, Error>`, `vmo_create_charged(q, size)`.

- [ ] **Step 1: Write the failing tests.** `quota_rules` runs as a ring-3 pair (parent "client" in a child job with `frames: 64`, spawning a "server" child in a sibling job and passing it a quota over a channel):
  - client: `quota_create(4)`, keeps a `READ`-only duplicate, sends the original;
  - server: `vmo_create_charged(q, 3 × 4096)` succeeds; then 2 pages more is `NoMemory`; reports back;
  - client: `quota_used == 3`; a ktest hook reads that the client's job usage rose by 3 frames and the server's did not;
  - server closes the object; client sees `quota_used == 0` and its job usage back;
  - the `READ` duplicate used for `vmo_create_charged` is `AccessDenied`;
  - client's job killed (by the test's parent) → the server's next `vmo_create_charged` is `Invalid`;
  - an object created against a quota stays charged after the quota's last handle closes, until the object dies.
  - `ktest!(message_charged_to_creator)` (kernel side, on `Job` and channel ends directly): job JA creates a channel; writes through the other end on behalf of job JB charge JA by each message's size and JB nothing; with JA's `kernel_bytes` limit set to its usage plus 3 × 64 KiB plus less than 64 KiB of slack, the fourth 64 KiB write is `NoMemory`; reading one lets the next succeed; closing both ends returns JA's usage to the start.
  - The phase 4 tests that asserted the writer pays now assert the creator pays.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: quotas; queued messages charged to the channel's creator`).

### Task 4: Follow-ups: W^X across mappings, root job, duplicate names, job usage

**Files:**
- Modify: `kernel/src/object/{memory.rs,job.rs}`, `kernel/src/mm/vmm.rs` (`map_object`, `unmap_object`), `kernel/src/user/syscalls/{memory.rs,job.rs,process.rs}`, `kernel/src/object/channel.rs` (bootstrap names), `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs` (`Bootstrap::take` doc, `job_usage`), `user/testprogs/src/bin/{spawn_rules.rs,vmo_rules.rs}`, `kernel/src/user/mod.rs` (ktest hook)

**Interfaces:**
- Produces:
  - `MemoryObject` counts `writable_maps` and `exec_maps` under its lock; `AddressSpace::map_object` refuses (`Invalid`) `MAP_EXEC` while `writable_maps > 0` and `MAP_WRITE` while `exec_maps > 0`; `unmap_object` and teardown decrement. `MemoryObject::write` is `Invalid` while `exec_maps > 0`. (Task 6's `dma_pin` uses the same check.)
  - `job_kill` on the root job: `AccessDenied`. The `SYS_JOB_KILL` doc drops "Killing the root job ends every process".
  - `spawn`: duplicate names in `args.names` are `Invalid`, checked with the other name checks, before any handle moves.
  - `SYS_JOB_USAGE = 59`: `job_usage(job, out: *mut JobLimits)`, `MANAGE` needed, writes `Job::usage()`'s image (`max_priority` reads 0). `sumi_rt::job_usage(h) -> Result<JobLimits, Error>`.
  - ktest-only hook `user::test_hooks::grant_execute(process, handle)` that adds `EXECUTE` to a memory-object handle.

- [ ] **Step 1: Write the failing tests.**
  - `ktest!(wx_across_mappings)`: process A maps object O writable; through the hook process B's handle gets `EXECUTE`; B's `vmo_map(O, MAP_EXEC)` is `Invalid`; after A unmaps, it succeeds; then A's `MAP_WRITE` and `vmo_write` are `Invalid`.
  - `spawn_rules` gains: names `b"a\0a\0"` for two handles is `Invalid`, and both handles are still the caller's (`handle_close` succeeds on each).
  - `ktest!(root_job_kill_denied)`: a ring-3 program given the root job gets `AccessDenied` from `job_kill`; every process is still alive.
  - `vmo_rules` gains `job_usage`: a child job's usage rises by 2 frames after a 2-page `vmo_create` by a process in it, falls back after close; a job handle without `MANAGE` is `AccessDenied`.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`fix: W^X across mappings, root job cannot be killed, duplicate spawn names refused; job_usage`).

### Task 5: ACPI, the I/O APIC, the hardware authority, interrupt and I/O port objects

**Files:**
- Create: `crates/sumi-acpi/{Cargo.toml,src/lib.rs}`, `kernel/src/arch/x86_64/{acpi.rs,ioapic.rs,vectors.rs}`, `kernel/src/object/{irq.rs,ioport.rs}`, `kernel/src/user/syscalls/hw.rs`, `user/testprogs/src/bin/irq_rules.rs`
- Modify: `Cargo.toml` (workspace members), `kernel/Cargo.toml`, `kernel/src/boot.rs` (RSDP request), `kernel/src/main.rs`, `kernel/src/arch/x86_64/{idt.rs,apic.rs,mod.rs}`, `kernel/src/object/{mod.rs,authority.rs}`, `kernel/src/user/{mod.rs,syscalls/mod.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`

**Interfaces:**
- Produces (`sumi-acpi`, `no_std`, no allocation): `find_madt(rsdp: &[u8], read: impl Fn(u64, usize) -> Option<&[u8]>) -> Result<Madt, AcpiError>`; `Madt::ioapics() -> impl Iterator<Item = IoApic { id: u8, address: u32, gsi_base: u32 }>`; `Madt::overrides() -> impl Iterator<Item = Override { isa_irq: u8, gsi: u32, active_low: bool, level: bool }>`; checksums verified; every length checked.
- Produces (`sumi-abi`): `SYS_IRQ_CREATE`, `SYS_IRQ_ACK`, `SYS_IOPORT_CREATE`, `SYS_IOPORT_READ`, `SYS_IOPORT_WRITE` (45–49); `IRQ_ISA`, `IRQ_MSI`, `MsiInfo`, `IRQ_RIGHTS`, `IOPORT_RIGHTS`, `HARDWARE_AUTHORITY_RIGHTS`, `rights::HARDWARE`, `Error::Busy`.
- Produces (kernel):
  - `acpi::init()` (after the heap; logs `acpi  ioapic N at 0x…, gsi A-B  ok`); `ioapic::route(gsi, vector, active_low, level)`, `ioapic::mask(gsi)`, `ioapic::unmask(gsi)`; every entry masked at init, delivery fixed, destination the BSP's APIC id.
  - `vectors::alloc() -> Option<u8>` / `vectors::free(u8)` over `DEVICE_VECTOR_FIRST..=DEVICE_VECTOR_LAST`, round-robin (a cursor that moves past each allocation, so a freed vector is reused only after the pool wraps); `idt::register` for each with one generic handler that looks the vector up in `irq::TABLE` and calls `Irq::fire()` if it has an owner (counting it as spurious otherwise), then EOI in both cases.
  - `authority::HardwareAuthority` (singleton, `Object::HardwareAuthority`), made by `authority::init` and placed in init's bootstrap as `hardware_authority` (Task 7 rewires init; until then ktests hand it to test programs through `user::test_hooks`).
  - `irq::Irq` (`Object::Irq(Arc<Irq>)`): `{ vector, source: Isa { gsi, level } | Msi, count: AtomicU32, signaled }`; `fire()` counts, asserts `SIG_SIGNALED`, masks a level line, then `wake_all` + `notify`; `ack() -> u32` clears and unmasks; `Drop` masks / frees the vector. Exclusivity table per ISA line and per vector (`Busy`).
  - `ioport::IoPorts { base: u16, count: u16 }` (`Object::IoPorts`), exclusivity per port (`Busy`), the reserved list (`AccessDenied`), `read(port, width)`, `write(port, width, value)`.
  - ktest hooks: `irq::fire_for_test(vector)` and `Irq::new_level_for_test(gsi)`.
- Produces (`sumi-rt`): `irq_create(hw, kind, number) -> Result<(Handle, Option<MsiInfo>), Error>`, `irq_ack(h) -> Result<u32, Error>`, `ioport_create`, `ioport_read`, `ioport_write`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-acpi`): a hand-built RSDP + XSDT + MADT image like QEMU q35's (4 local APICs, one I/O APIC at 0xFEC0_0000 with GSI base 0, overrides IRQ0→GSI2 and IRQ9 active-high level) parses to exactly that; an RSDT-only image too; a bad checksum is an error; every truncation of the image and 10 000 seeded random mutations return without panicking.
  - `ktest!(madt_found)`: one I/O APIC at 0xFEC0_0000 with 24 lines; the IRQ0 override is present.
  - `irq_rules` (ring 3, given `hardware_authority` by a ktest hook):
    - ports 0x60 and 0x64 (one object each); set the i8042 configuration byte's interrupt bits (command 0x20, read, `| 0x03`, command 0x60, write);
    - `irq_create(hw, IRQ_ISA, 1)`, `wait_async(irq, SIG_SIGNALED, port, 1)`; command 0xD2 then data 0x5A → a packet with key 1 within `deadline_after(1 s)`; `ioport_read(0x60, 1) == 0x5A`; `irq_ack == 1`;
    - the same through IRQ 12 with command 0xD3;
    - **Review Focus 1**, `irq_between_ack_and_rearm`: after a packet, `irq_ack`, inject another byte, sleep 20 ms (`wait_one` on a timer), then `wait_async` → `port_wait(p, 0)` returns the packet;
    - refusals: ISA 0, 2, 4 → `AccessDenied`; ISA 16 → `Invalid`; ISA 1 again while live → `Busy`, after closing it → OK; `IRQ_MSI` with `number != 0` → `Invalid`; ports (0x3F8, 8), (0xF4, 1), (0xCF8, 4), (0x40, 4), (0x20, 2), (0xA0, 2) → `AccessDenied`; an overlap with a live object → `Busy`; width 3 or a port outside the range → `Invalid`; the authority duplicated without `HARDWARE` → `AccessDenied`; a debug-log handle as `hw` → `WrongType`.
  - `ktest!(msi_irq_self_ipi)`: create an MSI interrupt, check `MsiInfo` (address `0xFEE0_0000 | bsp_apic_id << 12`, data = the vector), send a self-IPI to that vector, see `SIG_SIGNALED`, `ack() == 1`; after drop the pool's free count is back and the next allocation returns a different vector (round-robin); `irq_create` through the syscall path with an unmapped `out_msi` is `Fault` and leaves the free count unchanged.
  - `ktest!(level_line_masked_until_ack)`: a level-triggered test interrupt on an unused GSI is masked after `fire_for_test` and unmasked by `ack`.
  - `ktest!(vector_pool_exhausts)`: 112 MSI allocations succeed, the 113th is `NoMemory`; all freed afterwards.
  - `ktest!(unknown_vector_eoi)`: a self-IPI to an unallocated device vector, then a self-IPI to an allocated MSI vector still arrives (the first was EOIed).
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. Map ACPI table pages through `vmm::map_mmio` when the HHDM does not cover them.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS; the boot log shows the `acpi` line.
- [ ] **Step 5:** Commit (`feat: I/O APIC from ACPI, hardware authority, interrupt and I/O port objects`).

### Task 6: MMIO objects, PCI configuration and DMA

**Files:**
- Create: `kernel/src/object/dma.rs`, `kernel/src/arch/x86_64/pci.rs`, `user/testprogs/src/bin/hw_rules.rs`
- Modify: `kernel/src/object/{mod.rs,memory.rs}`, `kernel/src/mm/vmm.rs` (uncached object mappings), `kernel/src/user/syscalls/{hw.rs,mod.rs,memory.rs}`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `xtask/src/qemu.rs` (the disk, Global Constraints), `xtask/src/main.rs` (write `disk.img`)

**Interfaces:**
- Produces (`sumi-abi`): `SYS_MMIO_CREATE`, `SYS_PCI_CONFIG_READ`, `SYS_PCI_CONFIG_WRITE`, `SYS_DMA_CREATE`, `SYS_DMA_PIN`, `SYS_DMA_UNPIN` (50–55); `MMIO_RIGHTS`, `DMA_RIGHTS`.
- Produces (kernel):
  - `MemoryObject` gains a kind: `Paged` (today) or `Physical { base: PhysAddr }`. `create_physical(phys, size)` checks alignment, the 2^52 bound, the reserved ranges and exclusivity per page (`Busy`). Physical objects: `map_object` maps them with `NO_CACHE | WRITE_THROUGH`; `read`/`write` are `Invalid`; `Drop` frees no frames; charged as kernel bytes only.
  - `pci::config_read(bdf, offset, width) -> u32` / `pci::config_write(..)` under one `IrqSpinLock` across the 0xCF8 write and the 0xCFC access; `bdf` is `bus << 8 | dev << 3 | func` (bus ≤ 255, dev ≤ 31, func ≤ 7; `offset < 256`, aligned to `width` ∈ {1, 2, 4}, else `Invalid`).
  - `dma::Dma { bdf, pins: IrqSpinLock<Vec<Pin { object: Arc<MemoryObject>, charge: Charge }>> }` (`Object::Dma`): `pin(&self, object, job) -> Result<Vec<PhysAddr>, Error>` (`Invalid` for physical objects, `exec_maps > 0`, or already pinned here; it raises the object's `pinned` count, and `map_object` refuses `MAP_EXEC` while that is nonzero); `unpin(&self, object) -> Result<(), Error>`; `Drop`: `pci::config_write(bdf, 0x04, 2, command & !0x0004)` **then** releases the pins.
  - `Dma::create(bdf)` is `Busy` while a live `Dma` exists for that bdf (a per-bdf table whose entry `Drop` removes after the pins are released).
  - ktest hooks `dma::ORDER_LOG` (records `BusMasterOff` and `PinsReleased` in order) and `frames::is_allocated(PhysAddr) -> bool`.
- Produces (`sumi-rt`): `mmio_create`, `pci_config_read`, `pci_config_write`, `dma_create`, `dma_pin(dma, vmo, &mut [u64]) -> Result<usize, Error>`, `dma_unpin`.

- [ ] **Step 1: Write the failing tests.**
  - `hw_rules` (ring 3, given `hardware_authority`):
    - `pci_config_read(hw, 0, 0, 2) == 0x8086` (the q35 host bridge);
    - scanning bus 0 finds `1af4:1042` (the disk); its BAR4/5 pair (64-bit memory) is nonzero;
    - offset 256, width 3, or offset 2 with width 4 → `Invalid`;
    - `mmio_create` of the disk's BAR region succeeds; after setting the command register's memory-space bit (bit 1) itself, mapping it and reading the first virtio capability's region gives a value that is not `0xFFFF_FFFF`;
    - `mmio_create` of 0x10_0000 (usable RAM), 0xFEE0_0000 (local APIC) and 0xFEC0_0000 (I/O APIC) → `AccessDenied`; an unaligned address → `Invalid`; the same BAR twice → `Busy`; `vmo_read` on it → `Invalid`; `vmo_map(.., MAP_EXEC)` → `AccessDenied`;
    - `dma_create(hw, disk_bdf)`; a second `dma_create` for the same function while it lives → `Busy`; a 3-page object pins to 3 addresses; pinning it again → `Invalid`; `max = 2` → `Invalid`; `dma_unpin` then `dma_unpin` again → `Invalid`; pinning the MMIO object → `Invalid`; `dma_pin` with `out = 0x10` → `Fault`, and a following `dma_pin` with a good buffer succeeds (the faulted pin was undone).
  - `ktest!(mmio_mapping_uncached)`: the PTE of a mapped physical object has `NO_CACHE` and `WRITE_THROUGH`.
  - `ktest!(dma_pin_addresses_match)`: the addresses `dma_pin` returns equal the object's frames.
  - **Review Focus 3**, `ktest!(dma_quarantine_order)`: set Bus Master Enable on the disk, pin an object, drop every other reference to it, close the DMA object; `ORDER_LOG == [BusMasterOff, PinsReleased]`, the command register's bit 2 reads 0, and each of the object's own frames (recorded at creation) is still allocated when `BusMasterOff` is logged and free after the close (`frames::is_allocated`; not the global free count, which other cores move).
  - `ktest!(dma_survives_one_handle)`: with two handles to one DMA object, closing one keeps the pins and bus mastering.
  - `ktest!(dma_pinned_not_executable)`: a pinned object given `EXECUTE` through Task 4's hook cannot be mapped `MAP_EXEC` (`Invalid`); after `dma_unpin` it can.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: MMIO objects, PCI configuration access, DMA objects with quarantine`).

### Task 7: The initial ramdisk; init from the ramdisk

**Files:**
- Create: `crates/sumi-initrd/{Cargo.toml,src/lib.rs}` (reader `no_std`; writer behind feature `std`)
- Rename: `user/init` → `user/mizu` (package and binary `mizu`)
- Modify: `Cargo.toml`, `xtask/Cargo.toml`, `xtask/src/{user.rs,image.rs,qemu.rs,main.rs}`, `kernel/Cargo.toml`, `kernel/src/boot.rs` (module request), `kernel/src/main.rs`, `kernel/src/user/mod.rs` (`init_bootstrap`, embedded ELFs, the ktest that used `INIT_ELF`), `user/mizu/src/main.rs`, `user/mizu/Cargo.toml`

**Interfaces:**
- Produces (`sumi-initrd`):
  - `Archive::new(bytes: &[u8]) -> Archive`, `Archive::entries() -> impl Iterator<Item = Result<Entry<'_>, InitrdError>>`, `Entry { path: &str, kind: EntryKind::{File, Dir}, data: &[u8] }` (ustar: `prefix/name`, octal sizes, header checksum verified, stops at two zero blocks; other entry types are skipped); `Archive::find(path) -> Option<&[u8]>` (files only).
  - `std` feature: `Writer::new() -> Writer`, `add_dir(path)`, `add_file(path, data)`, `finish() -> Vec<u8>` (paths up to 255 bytes, split into prefix and name).
- Produces (xtask):
  - `Program` gains `dest: Dest::Embed(env) | Dest::Initrd(path)`; non-test programs go to `bin/<name>`; `user/conf/services.conf` and `user/conf/drivers.conf` (empty files for now, filled in Tasks 11–12) go to `etc/`.
  - `image::build` writes `esp/boot/sumi.initrd` and adds `module_path: boot():/boot/sumi.initrd` to the entry in `limine.conf` (check the syntax against `target/limine`'s `CONFIG.md` for v11).
  - `qemu::run_until(cmd: Command, script: &[Step], fail_on: &[(&str, &str)], timeout: Duration) -> Result<(), String>`: starts QEMU, streams serial line by line (ANSI stripped, split into tag and message per Global Constraints), walks `script` in order (`Step::Expect { tag, text }` waits for a matching line; `Step::Monitor(cmd)` sends an HMP command, wired up in Task 11), fails at once on a `PANIC` line or any `fail_on` match, and kills QEMU when done or timed out (the error names the step it was waiting for and quotes the last 40 lines).
  - `cargo xtask test` gains a **normal boot check** through `run_until`: the `initrd` line, then the phase 5 echo exchange and `cores` line, within 120 s.
- Produces (kernel):
  - `boot::modules()`; `user::initrd()` finds the module whose path ends in `/sumi.initrd`, copies it into a `MemoryObject` charged to the root job, and returns it with the archive.
  - Non-ktest builds embed no user program. `kmain_thread` spawns `bin/mizu` from the ramdisk (`panic!("no initrd module")` / `panic!("initrd has no bin/mizu")` otherwise) and logs `initrd  N files, X KiB  ok`.
  - `init_bootstrap` gives `debug_log`, `root_job`, `identity_authority`, `hardware_authority`, `initrd` (`READ | MAP | DUPLICATE | TRANSFER`), and `debug_authority` with SIP off.
- Produces (`mizu`, interim): the phase 5 init's behaviour, but `echo` and `cores` are read from `initrd` (map it, `Archive::find("bin/echo")`, copy into a fresh object, spawn).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-initrd`): writer → reader round trip for files with names of 1, 99, 100 and 200 bytes and directories; `find` hits and misses; a header with a wrong checksum → `Err`; a size running past the end → `Err`; every truncation and 10 000 seeded random byte strings → no panic, bounded iterations.
  - `ktest!(initrd_module_present)`: the module exists and `bin/mizu` is a valid ELF (`sumi_elf` accepts it).
  - The normal boot check above, written first: it fails until the ramdisk exists.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS. `tar tvf target/sumi/esp/boot/sumi.initrd` lists `bin/mizu`, `bin/echo`, `bin/cores`, `etc/`.
- [ ] **Step 5:** Commit (`feat: initial ramdisk as a boot module; init (mizu) starts from it`). **Milestone A is complete.**

## Milestone B: Services

### Task 8: User heap, the call helper and the wire protocols

**Files:**
- Create: `user/sumi-rt/src/{heap.rs,vm.rs,call.rs}`, `crates/sumi-proto/{Cargo.toml,src/lib.rs,src/header.rs,src/path.rs,src/dir.rs,src/file.rs,src/input.rs,src/block.rs,src/device.rs,src/devices.rs,src/echo.rs,src/keeper.rs}`, `user/testprogs/src/bin/{heap_rules.rs,call_rules.rs}`
- Modify: `Cargo.toml`, `user/sumi-rt/{Cargo.toml,src/lib.rs}`, `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-rt`):
  - `#[global_allocator]` over `linked_list_allocator::Heap` behind `sumi_rt::sync::Mutex`; on exhaustion it maps another object of `max(HEAP_CHUNK, round_up(size, 4096) + align)` bytes at the heap's end and extends; when that fails it logs `out of memory` through the panic log handle and exits with code 101.
  - `vm::map_anywhere(vmo: Handle, size: u64, flags: u64) -> Result<u64, Error>` from `VM_BASE` and `vm::unmap(addr: u64, size: u64) -> Result<(), Error>`: a bump pointer plus a list of unmapped ranges, reused first-fit by a mapping of the same size (reuse phase 5's thread-stack allocator if it exists).
  - `call(ch, request: &mut [u8], handles: &[Handle], reply: &mut [u8], reply_handles: &mut [Handle], deadline_ns) -> Result<MsgInfo, Error>`: writes a fresh nonzero `txid` into `request[0..4]`, writes, then reads until a message with that `txid` arrives (others are dropped, their handles closed) or the deadline passes (`TimedOut`). Its doc says that the one event a request-reply connection carries, `OnOpen`, is consumed by `ns::open` before the connection is handed out, and that clients with several requests in flight match replies themselves.
- Produces (`sumi-proto`, `no_std`, `alloc` only where a message holds a list): `Header`, `HEADER_LEN = 16`, the ordinals, statuses, kinds and flags of the Global Constraints; `path::check(path: &str, allow_leading_slash: bool) -> Result<Components<'_>, Status>`; for each message `fn encode(&self, buf: &mut [u8]) -> Result<usize, Status>` and `fn decode(buf: &[u8]) -> Result<Self, Status>`:
  - `dir::{Open { flags, path, on_behalf_of: Option<Stamp> }, OnOpen { status, kind }, ReadDir { cursor }, ReadDirReply { next_cursor, entries }, Derive { keep, add }, Bind { path }, Unbind { path }, BindScope { scope }}` (handle positions documented on each: `Open` 1 server end; `Derive` server end, quota, then one per `add`, at most 64 keep and 14 add paths; `Bind` 1 node connection; `BindScope` 1 server end);
  - `file::{Stat, StatReply { size, kind }, Read { offset, len }, GetVmo, GetVmoReply { size }}`;
  - `input::{InputEvent { time_ns, kind, code, value }, Events}` (1..=64 events), kinds `KEY` 1, `REL` 2, `BUTTON` 3;
  - `block::{GetInfo, Info { sectors, sector_size, read_only }, AttachVmo, Attached { id }, DetachVmo { id }, Io { id, offset, sector, count }}` (`READ`/`WRITE` share `Io`), `Flush`; `MAX_SECTORS_PER_IO = 128`;
  - `device::DeviceInfo { bus: Pci { bdf, vendor, device, class } | Isa { name }, bars: [Bar { kind: None | Mem32 | Mem64 | Io, size }; 6], msix: Option<Msix { bar, offset, entries }>, msi: Option<MsiInfo>, n_mmio, n_irq, has_dma, n_io }` (handles in the order: MMIO per memory BAR, interrupts, DMA, I/O ports);
  - `devices::{List, ListReply { entries: [DriverEntry { name, device, state, restarts, pid }] }, Restart { name }}`, states `RUNNING` 1, `RESTARTING` 2, `GAVE_UP` 3;
  - `echo::Echo { bytes }`; `keeper::{Keep { bytes }, HowMuch, HowMuchReply { pages }}`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-proto`): every message encodes and decodes to itself; every truncation of every encoding is `Err(BAD_MESSAGE)`; 10 000 seeded random buffers per decoder never panic; `path::check` accepts `a/b`, `/a/b` (when allowed) and 1024-byte paths, and rejects `""` for non-empty-required uses, `a//b`, `a/`, `.`, `..`, `a/../b`, a 256-byte component, a 1025-byte path, a NUL, invalid UTF-8.
  - `heap_rules` (ring 3): 1000 `Vec<u8>` of 10 KiB each, freed, then again (the heap does not grow past 2 × the first peak, measured with `job_usage`); four threads `Box` and free 10 000 objects concurrently; in a job with `frames: 64`, allocating 1 MiB ends the process with `Exited(101)`; one 1 MiB `Vec` (larger than `HEAP_CHUNK`) in a roomy job succeeds; 1000 rounds of `map_anywhere` + `unmap` of a 2-page object return the same address each time.
  - `call_rules` (ring 3, two threads over a channel pair): a call gets its reply; a server that answers the first call only after the caller's deadline passed makes that call `TimedOut`, and the next call gets its own reply (the stale one is discarded).
- [ ] **Step 2:** Run `cargo test -p sumi-proto` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: user heap, call helper, wire protocols`).

### Task 9: The config grammar and the supervisor state machine (host only)

**Files:**
- Create: `crates/sumi-config/{Cargo.toml,src/lib.rs}`, `crates/sumi-supervise/{Cargo.toml,src/lib.rs}`
- Modify: `Cargo.toml` (members and default-members)

**Interfaces:**
- Produces (`sumi-config`, `no_std` + `alloc`):
  - `parse(text: &str) -> Result<Config, ConfigError>`, `ConfigError { line: u32, reason: String }`.
  - `Config { nodes: Vec<Node> }`; `Node { kind: Kind::{Service, Supervisor, Driver}, name, line, parent: Option<String>, program: Option<String>, restart: Restart::{Always, OnCrash, Never}, max_restarts: u32, window_s: u32, backoff_min_ms: u32, backoff_max_ms: u32, ns: Vec<String>, bind: Option<String>, publish: Vec<(String, String)>, grants: Vec<Grant::{Job, HardwareAuthority, IdentityAuthority}>, limits: Limits, matches: Option<Match::{Pci { vendor: u16, device: u16 }, Isa(String)}> }`. A service's `publish = /svc/x` becomes `("", "/svc/x")`; a driver's `kbd:/dev/kbd0` becomes `("kbd", "/dev/kbd0")`.
  - `Limits` holds the five `JobLimits` fields as `Option<u64>` (sizes take `K`/`M`) and `to_job_limits()` (missing = `u64::MAX`).
  - `Config::check(&self, root_scope: &str) -> Result<(), ConfigError>`: spec §12.3's rules (unique names `[a-z0-9-]{1,32}`, parents defined earlier and of kind supervisor or `mizu`, `grants` other than `job` only under `mizu`, a child's `ns` paths inside its parent's `ns` (a supervisor's `ns` implicitly includes `/boot`; `mizu`'s is the whole system view), `bind` and `publish` inside the parent's bind scope (`mizu`'s is `/`), `program` under `/boot/`, no node named `ma` (`mizu` starts it itself)).
  - `Config::check_drivers(&self) -> Result<(), ConfigError>` for `drivers.conf`: only kind `driver`, no `parent`, `match` and `program` required, every `publish` path under `/dev/`.
  - `Config::children_of(&self, name) -> impl Iterator<Item = &Node>` in file order.
- Produces (`sumi-supervise`, `no_std` + `alloc`):
  - `Policy { max_restarts, window_ns, backoff_min_ns, backoff_max_ns }`; `ChildSpec { restart: Restart }`; `Ended::{Clean, Crash}`.
  - `Supervisor::new(policy_per_child: Vec<(ChildSpec, Policy)>, escalates: bool)`; `start(&mut self, now) -> Vec<Action>` (`Start(i)` for each child in order); `exited(&mut self, i, how: Ended, now) -> Vec<Action>`; `tick(&mut self, now) -> Vec<Action>`; `next_deadline(&self) -> Option<u64>`; `state(i) -> ChildState::{Running, Waiting { until }, Stopped, GaveUp}`; `restarts(i) -> u32`.
  - `Action::{Start(usize), Stop(usize), GiveUp(usize), Escalate}`. On the cap: if `escalates`, `Stop(j)` for every other running child in reverse start order, then `Escalate`; else `GiveUp(i)`. (`ma` is not a child: `mizu` watches it outside the state machine.)

- [ ] **Step 1: Write the failing tests** (host).
  - `sumi-config`: spec §12.3's example parses to the expected nodes; each error names its line: unknown key, unknown kind, duplicate name, bad name, unknown parent, forward parent, `grants = hardware_authority` below a supervisor, `ns = /dev` under a parent without `/dev`, `publish` outside the parent's bind scope, a node named `ma`, a malformed `limits` item, a `match` of a bad form; in `check_drivers`, a driver with a `parent` and a driver publishing `/svc/x`; comments, blank lines and spaces around `=` are fine; 10 000 seeded random texts never panic.
  - `sumi-supervise` with a fake clock:
    - `backoff_sequence`: an `always` child crashing at once each time restarts after 100, 200, 400, 800, 1600 ms;
    - `cap_root_gives_up`: the 6th crash within 60 s gives `GiveUp(i)`; other children keep running;
    - `cap_escalates`: with `escalates`, the 6th crash gives `Stop` for the other running children in reverse order, then `Escalate`;
    - `window_slides`: a crash every 13 s for 10 minutes never gives up;
    - `on_crash_clean_exit_stays_down`, `never_stays_down`, `always_restarts_clean_exit`;
    - `next_deadline` is the earliest pending restart; `tick` before it does nothing, at it gives `Start(i)`.
- [ ] **Step 2:** Run `cargo test -p sumi-config -p sumi-supervise`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run them. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: service config grammar and supervisor policy state machine`).

### Task 10: The namespace tree and `ma`

**Files:**
- Create: `crates/sumi-ns/{Cargo.toml,src/lib.rs}`, `user/ma/{Cargo.toml,src/main.rs}`, `user/sumi-rt/src/{ns.rs,serve.rs}`, `user/testprogs/src/bin/{ns_rules.rs,ns_bootstub.rs}`
- Modify: `Cargo.toml`, `user/sumi-rt/src/lib.rs`, `xtask/src/user.rs` (`ma` to the ramdisk; `ma` also embedded in ktest builds for this task's test), `kernel/src/user/mod.rs` (ktest)

**Interfaces:**
- Produces (`sumi-ns`, `no_std` + `alloc`; opaque `ViewId`, `NodeId`, `MountId`):
  - `Namespace::new() -> (Namespace, ViewId)`: the system view with empty `svc` and `dev` directories.
  - `bind(&mut self, view, scope: &str, owner: ConnId, path: &str, mount: MountId) -> Result<Option<MountId>, NsError>`: `AccessDenied` outside `scope`, on a view other than the system view, or over a mount owned by another live connection; replaces a mount in place (returns the old id to close) or revives a dead one; `BadPath` over a directory.
  - `unbind(&mut self, view, scope, owner, path) -> Result<MountId, NsError>`: the node stays, dead.
  - `mount_dead(&mut self, mount)` (its server closed) and `owner_closed(&mut self, owner: ConnId) -> Vec<MountId>` (its mounts become dead and ownerless; returns the ids to close).
  - `derive(&mut self, from: ViewId, keep: &[&str], add: &[(&str, MountId)]) -> Result<ViewId, NsError>`: keep paths resolve only through the service's own nodes (`NotFound` for a missing path or one inside a mount); `/` keeps everything; overlapping keeps → `BadPath`; an add inside a kept path → `BadPath`; at most 64 keep and 14 add.
  - `resolve(&self, view, path) -> Result<Resolved, NsError>`, `Resolved::{Dir(NodeId), Mount { mount: MountId, rest: String }}`; `Unavailable` through a dead mount.
  - `read_dir(&self, node, cursor: u32, max_bytes: usize) -> (Vec<(String, Kind)>, u32)`.
  - `view_size(&self, view) -> usize` (bytes, for the deposit); `release_view(&mut self, view) -> Vec<MountId>` (mounts no longer referenced anywhere).
  - `NsError` maps one-to-one to the protocol statuses.
- Produces (`ma`): bootstrap `debug_log`, `boot` (node connection, mounted at `/boot` at start), `admin` (server end: a system-view connection with scope `/`). One port; every connection keyed. Per connection: `{ view, node, scope: Option<String>, client_pid }`. Implements `Open` (serve, or forward with `on_behalf_of` = the request's stamp, or the incoming `on_behalf_of` when the stamp is `ma`'s own pid; `UNAVAILABLE` when the forward's `channel_write` fails), `ReadDir`, and, as requests with a status reply (spec §10.4), `Derive` (deposit: `max(1, ceil(view_size / 4096))` pages via `vmo_create_charged`, mapped with `vm::map_anywhere`, handle and quota closed; `vm::unmap` when the view goes), `Bind`, `Unbind`, `BindScope`; a failed `Derive` or `BindScope` closes the new end. Caps: per client pid 64 directory connections and 64 views, `MAX_CLIENT_CONNECTIONS` in all (`NoMemory`). Watches every mount channel on its port: reads and discards what arrives (closing its handles), and calls `mount_dead` on `PEER_CLOSED`; calls `owner_closed` when a scope connection closes. Any decode error: `BAD_MESSAGE` (for an `Open`, `OnOpen { BAD_MESSAGE }` on its server end if one came, else nothing). Logs `ma  namespace up`.
- Produces (`sumi-rt`):
  - `ns::root() -> Option<Handle>` (bootstrap `ns`, taken once);
  - `ns::open(dir: Handle, path: &str, flags: u32, deadline_ns) -> Result<(Handle, u32 /*kind*/), i32 /*status*/>` (creates the pair, sends `Open`, waits for `OnOpen`);
  - `ns::open_wait(dir, path, flags, deadline_ns)` (retries `NOT_FOUND` and `UNAVAILABLE` every 50 ms until the deadline);
  - `ns::derive(view: Handle, keep: &[&str], add: &[(&str, Handle)], quota: Handle) -> Result<Handle, i32>`;
  - `ns::bind(conn, path, node: Handle) -> Result<(), i32>`, `ns::unbind(conn, path)`, `ns::bind_scope(conn, scope) -> Result<Handle, i32>`, `ns::read_dir(dir) -> Result<Vec<(String, u32)>, i32>`;
  - `ns::derive`, `ns::bind`, `ns::unbind` and `ns::bind_scope` use `call` (status replies);
  - `serve::on_open(server_end: Handle, status: i32, kind: u32)` (writes `OnOpen`; closes on failure);
  - `serve::Server`, the loop helper every service uses: accepts opens on `outgoing`, at most `CONNECTIONS_PER_PID` connections per client pid, closes a connection whose reply write fails with `ShouldWait` or `NoMemory`, and passes `on_behalf_of` to the handler only for opens that arrived on `outgoing` (`None` elsewhere).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-ns`), one test per rule of spec §11: open through a synthetic dir; resolve into a mount with the rest of the path; bind creates intermediate dirs; rebind keeps the node, so a view that linked it resolves to the new mount; bind outside scope → `AccessDenied`; bind on a derived view → `AccessDenied`; derive keep `/dev` sees a later bind under `/dev`; derive keep `/dev/kbd0` does not see `/dev/mouse0`; derive of a missing path → `NotFound`; add inside a kept path → `BadPath`; 65 keep → error; a derived view cannot reach what its parent could not; `release_view` returns exactly the unreferenced mounts; `read_dir` pages with a cursor; unbind leaves a dead node (`Unavailable`) that a later bind revives, also seen through a derived view; a rebind by a second owner → `AccessDenied`, allowed after `owner_closed`; keep of a path inside a mount → `NotFound`; keeps `/svc` and `/svc/x` together → `BadPath`; keep `/` copies the view; 15 adds → error.
  - **Review Focus 4**, host `ns_hostile_requests`: `ma`'s request handler is a function `handle(&mut State, msg: &[u8], handles: &[Handle-ids]) -> Vec<Effect>` in `sumi-ns` (or a test module of `ma` built for the host); 10 000 seeded random messages plus a fixed list (truncated header, ordinal 9999, path length past the buffer, `..`, `Open` with no handle, `Bind` with two handles, `Derive` with 70 paths, `Bind` on a connection without a scope) each give an error effect, and the state still serves a normal `Open` afterwards.
  - `ktest!(ns_end_to_end)`: spawns `ma` with `ns_bootstub` as its `boot` server (a tiny program serving `/boot/hello` with the file protocol's `Stat`) and runs `ns_rules` with the admin connection. `ns_rules` checks:
    - bind `/svc/x` to a channel it serves; `open("/svc/x")` from a second connection reaches its server as `Open("")` with a server end and `on_behalf_of.pid` = its own pid;
    - derive keep `/svc/x` with a 1-page quota; through that view `/boot/hello` is `NOT_FOUND`, `/svc/x` works, `/svc/../boot` is `BAD_PATH`; `quota_used` is ≥ 1, and 0 after the view's connection is closed;
    - derive with a quota of 0 pages → `NoMemory`;
    - `bind_scope("/svc")` then binding `/dev/y` through it → `AccessDenied`;
    - binding `/svc/x` again through a second `/svc` scope connection while the first lives → `AccessDenied`;
    - the `/svc/x` server writes 10 junk messages (one carrying a handle) into its node connection; `open("/svc/x")` still works;
    - after the `/svc/x` server closes its end, `open("/svc/x")` → `UNAVAILABLE`; binding a fresh channel there through the first connection makes it work again;
    - **Review Focus 4**, `ma_survives_garbage`: 200 malformed messages on its connection, then a normal `open("/boot/hello")` still works, and `ma` has not exited.
- [ ] **Step 2:** Run `cargo test -p sumi-ns` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: namespace service ma and the namespace client`).

### Task 11: `mizu` (init), `bunchin` (supervisor) and the services boot test

**Files:**
- Create: `user/bunchin/{Cargo.toml,src/main.rs}`, `user/sumi-rt/src/supervise.rs` (the shared child-starting code), `user/conf/services.conf`, `user/testconf/services.conf`, `user/testprogs/src/bin/{selftest.rs,nschild.rs,crashy.rs,alwayscrash.rs,keeper.rs}`
- Modify: `user/mizu/src/main.rs` (rewritten), `user/echo/src/main.rs` (becomes a service), `Cargo.toml`, `xtask/src/{user.rs,image.rs,main.rs,qemu.rs}`

**Interfaces:**
- Produces (`sumi-rt::supervise`, used by `mizu`, `bunchin` and Task 12's `fudebako`):
  - `start_child(ctx: &Ctx, node: &sumi_config::Node) -> Result<Running, StartError>` doing spec §12.2's steps in order: fresh job (`job_create(ctx.job, limits)`), `ns::derive(ctx.view, node.ns, [], quota)`, `publish` (channel pair, `ns::bind` the client end before spawning, server end as `outgoing`), `bind` (`ns::bind_scope`, as `ns_bind`), `grants` (`job` duplicate of the child's job; authorities from `ctx`), supervisors also get `name` (a channel with one message: the node name), the ELF (`/boot` `GetVmo` with a quota sized to the file, or `ctx.elf(path)` for `mizu`), `spawn` named `node.name`, process handle reduced to `WAIT | MANAGE`, `wait_async(process, SIG_EXITED, port, key)`.
  - `Running { job, process, key }`; `stop(running)` = `job_kill` + wait for `SIG_EXITED` (1 s deadline); `after_exit(running) -> ProcessStatus`, which polls `job_usage` every 20 ms for up to 1 s until processes, threads and frames are all 0, logs `<child>'s job still holds …` (kernel bytes included for information) if they are not, then closes the job.
  - The loop helper: one port, one `Timer` set to `Supervisor::next_deadline()`, `Action`s applied in order, the log lines of spec §12.4.
- Produces (`mizu`): spec §12.5. Serves `/boot` from the ramdisk (directories from paths; `Open`, `ReadDir`, `Stat`, `Read` ≤ 32 KiB, `GetVmo` with a quota) on the node connection it gives `ma`; system view connection kept from `admin`; `system` job (`JobLimits::UNLIMITED`); root `Supervisor` with `escalates = false`; `ma` started by `mizu` itself before the config is read (spec §12.5, limits of §11.5), its exit watched on the same port: on it, logs spec §12.4's line, `job_kill(system)`, then waits forever; on a config error logs `mizu  services.conf:N: reason` and starts nothing from the config.
- Produces (`bunchin`): takes `debug_log`, `ns`, `ns_bind`, `job`, `name`; reads `/boot/etc/services.conf` through `ns`; supervises `children_of(name)` with `escalates = true`; on `Escalate` stops the rest and exits with `EXIT_ESCALATE`. Spawned as its node name, so its log tag is that name.
- Produces (`echo`): serves its `outgoing` through `serve::Server`: `Open("")` gives a connection that answers `Echo` with the same bytes.
- Produces (configs): `user/conf/services.conf` = spec §12.3's example minus `fudebako` (Task 12) and `devdemo` (Task 14); `user/testconf/services.conf`:
  - `fudebako` added in Task 12 (`ma` is in no config);
  - `crashy` (`parent = mizu`, `restart = always`, `max_restarts = 3`, `window_s = 60`, `publish = /svc/crashy`);
  - supervisor `tests` (`parent = mizu`, `ns = /boot /svc /dev`, `bind = /svc`, `max_restarts = 5`): `echo` (`publish = /svc/echo`), `keeper` (`publish = /svc/keeper`), `selftest` (`restart = never`, `ns = /boot /svc /dev`, `grants = job`);
  - supervisor `flaky` (`parent = mizu`, `restart = on-crash`, `max_restarts = 1`) with child `alwayscrash` (`restart = always`, `max_restarts = 2`).
- Produces (test programs): `crashy` serves `/svc/crashy`, answering `Echo` with its pid, and crashes (null dereference) 50 ms after its first answer; `alwayscrash` exits 1 at once; `keeper` serves `KEEP` (stores the bytes in an object created against the quota sent with the request) and `HOW_MUCH`, and drops a client's object when its connection closes; `selftest` runs its checks in order, logs `selftest  <check> passed` or `selftest  <check> failed: <reason>`, and finally `selftest  all checks passed` or `selftest  FAILED: <list>`.
- Produces (xtask): `cargo xtask test` adds the **services boot**: the normal kernel, the test ramdisk (`user/testconf/services.conf` replaces `etc/services.conf`; test programs go to `bin/`), a fresh `disk.img`, `-monitor unix:target/sumi/mon.sock,server,nowait`; it runs through Task 7's `run_until` with `Expect(selftest, "all checks passed")` within 300 s and `fail_on` = (`selftest`, `FAILED`) and (any tag, `still holds`); the kernel `PANIC` line and the timeout fail as always. `run_until` gains the monitor side behind `Step::Monitor`: `Monitor::connect(path)` and `Monitor::command(&str)` (HMP over the socket), for Task 12.

- [ ] **Step 1: Write the failing checks** in `selftest` (and the xtask services boot that runs them):
  - `boot_listing`: `read_dir("/boot")` contains `bin` and `etc`; `/boot/etc/services.conf` read through `Read` equals its `GetVmo` copy; `GetVmo` of `/boot/bin/selftest` with a one-page quota → `NoMemory`.
  - `narrowing`: `selftest` derives a view keeping only `/svc/echo` and spawns the test program `nschild` (from `/boot/bin/nschild`, into a job made below its own) with it; `nschild` reports back over a channel `NOT_FOUND` for `/boot` and `/dev`, `BAD_PATH` for `/svc/../boot`, and an `Echo` round trip through `/svc/echo`.
  - `echo_call`: `call` on `/svc/echo` returns the bytes.
  - **Review Focus 5**, `crashy_backoff_and_give_up`: `selftest` opens `/svc/crashy` with `open_wait` and calls `Echo`, reopening with `open_wait` after each `PEER_CLOSED`, for up to 20 s. It sees exactly 4 distinct pids (the first start and three restarts); the gap from each `PEER_CLOSED` to the next instance's first answer is at least 80, 180 and 380 ms (the backoff minus 20 ms); then opens answer `UNAVAILABLE` for 2 s. xtask also expects (`mizu`, `gave up on crashy`), and no `still holds` line appears.
  - `escalation` (xtask log check): (`mizu`, `gave up on flaky`) appears.
  - `quota_keeper`: `selftest` sends `KEEP` of 10 000 bytes with a 4-page quota (keeping a `READ` duplicate); `quota_used` ≥ 3; after closing the keeper connection, `quota_used` returns to 0 within 1 s.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (the services boot times out).
- [ ] **Step 3: Implement** as in Interfaces. The normal boot check (Task 7) now expects the `initrd` line, (`ma`, `namespace up`) and the `cores` line; the phase 5 echo exchange leaves the normal boot until Task 14's `devdemo` calls echo.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS, the services boot included.
- [ ] **Step 5:** Commit (`feat: init (mizu) and supervisors (bunchin) from the service config; services boot test`).

### Task 12: The device manager, the driver library and the PS/2 driver

**Files:**
- Create: `crates/sumi-ps2/{Cargo.toml,src/lib.rs}`, `user/fudebako/{Cargo.toml,src/main.rs,src/pci.rs}`, `user/i8042/{Cargo.toml,src/main.rs}`, `user/sumi-rt/src/driver.rs`
- Modify: `Cargo.toml`, `user/conf/{services.conf,drivers.conf}`, `user/testconf/services.conf`, `user/testprogs/src/bin/selftest.rs`, `xtask/src/{user.rs,main.rs}`

**Interfaces:**
- Produces (`sumi-ps2`, `no_std`):
  - `KeyDecoder::new()`, `feed(&mut self, byte: u8) -> Option<(u16 /*HID usage*/, bool /*down*/)>` for scancode set 1 with `E0` and `E1` prefixes (Pause gives usage 0x48 down and up; Print Screen 0x46);
  - `MouseDecoder::new(wheel: bool)`, `feed(&mut self, byte: u8) -> Option<MousePacket { dx: i16, dy: i16 /*down positive*/, wheel: i8, buttons: u8 }>`, dropping bytes until a first byte with bit 3 set.
- Produces (`sumi-rt::driver`): `DeviceInfo` intake from bootstrap `device` (`fn take_device() -> Result<(DeviceInfo, DeviceHandles), Error>`), `IoPorts`, `Mmio` (mapped with `vm::map_anywhere`, `read32`/`write32`/`read16`/`write16`/`read8`/`write8` volatile), `Irq { arm(port, key), ack() }`, `Dma { pin(vmo) -> Vec<u64> }`, `raise_priority()` (sets the thread to its job's ceiling via `thread_set_priority(thread_self(), PRIORITY_MAX)` falling back to lower values on `AccessDenied`), and `InputServer` (accepts `Open("kbd")`-style opens on `outgoing`, exactly one live reader per node, `BUSY` otherwise, `Events` batching up to 64, drop-and-log-once when the reader's queue is full).
- Produces (`fudebako`): spec §13.1. Bootstrap `debug_log`, `ns`, `ns_bind`, `job`, `hardware_authority`, `outgoing`. Reads `/boot/etc/drivers.conf` (`check_drivers`; on an error it logs it, starts no driver, and still serves `/svc/devices`); supervises drivers with `escalates = false`; retries `Busy` from any create call with backoff (50 ms doubling) for up to 2 s; for `isa:i8042` builds ports 0x60 and 0x64 and ISA interrupts 1 and 12; starts the driver through `sumi-rt::supervise` (driver policy, empty namespace, `outgoing`, `device` carrying `DeviceInfo` + handles); binds each `publish` pair by `Open(node, NODE)` on the outgoing client end, then `ns::bind`. On a driver's exit: closes its resources, `Supervisor::exited`, and on `Start` recreates them. Logs `fudebako  i8042 → /dev/kbd0 /dev/mouse0`. Serves `/svc/devices` on `outgoing` through `serve::Server` (`Open("")`; `List`, `Restart` = kill the driver's job). The PCI path arrives in Task 13; this task already enumerates PCI and logs what it finds without matching it.
- Produces (`i8042`): spec §13.4 bring-up with 100 ms deadlines per controller byte (exit code 2 on a dead controller); one port with keys 1 (IRQ 1) and 12 (IRQ 12) and the outgoing connections; the §6.3 loop order (ack, then drain while status bit 0 is set, routing by status bit 5 to keyboard or mouse); events per spec §13.3 (value 2 for a make of a key already down); publishes `kbd` and `mouse`, adding `outgoing` to its port only after bring-up; raises its priority.
- Produces (configs): `drivers.conf` with `[driver i8042]` (`match = isa:i8042`, `program = /boot/bin/i8042`, `publish = kbd:/dev/kbd0 mouse:/dev/mouse0`, `limits = max_priority:24`); `fudebako` added to both `services.conf` files as in spec §12.3 (with `publish = /svc/devices`).
- Produces (xtask): the services boot script gains `Expect(selftest, "ready for input")`, then `Monitor` steps `sendkey a`, `sendkey shift-b`, `mouse_move 10 -5`, `mouse_button 1`, `mouse_button 0`, 200 ms apart.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-ps2`): every set 1 key in the table (letters, digits, F1–F12, arrows and the `E0` block, keypad, modifiers both sides) maps to its HID usage, make and break; Pause and Print Screen sequences; a mouse stream that starts mid-packet resynchronises; 4-byte wheel packets; random bytes never panic.
  - `selftest` gains:
    - `devices_list`: `/svc/devices` `List` shows `i8042` running with 0 restarts;
    - `input` (driven by xtask): `open_wait("/dev/kbd0")` and `/dev/mouse0`; logs `selftest  ready for input`; within 30 s receives KEY 0x04 down and up, KEY 0xE1 (left shift) down, 0x05 down, then 0x05 up and 0xE1 up in either order; REL x events summing to 10 and REL y events summing to −5 (HMP's `mouse_move` takes screen coordinates, down positive, like Sumi's events; QEMU may split a move over several packets, so the check sums them); BUTTON 1 down then up;
    - `kbd_busy`: a second `open("/dev/kbd0")` is `BUSY`.
  - The normal boot check expects (`fudebako`, `i8042 → /dev/kbd0 /dev/mouse0`).
- [ ] **Step 2:** Run `cargo test -p sumi-ps2` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: device manager fudebako and the PS/2 keyboard and mouse driver`).

### Task 13: virtio-blk

**Files:**
- Create: `crates/sumi-virtio/{Cargo.toml,src/lib.rs,src/queue.rs,src/pci.rs}`, `user/virtio-blk/{Cargo.toml,src/main.rs}`
- Modify: `Cargo.toml`, `user/fudebako/src/{main.rs,pci.rs}`, `user/conf/drivers.conf`, `user/testprogs/src/bin/selftest.rs`, `xtask/src/user.rs`

**Interfaces:**
- Produces (`sumi-virtio`, `no_std`):
  - `pci::Caps::parse(read_config: impl Fn(u8) -> u32) -> Result<Caps, VirtioError>`: the common, notify (with `notify_off_multiplier`), ISR and device capabilities as `(bar, offset, length)`, and the MSI-X capability (`table_bar`, `table_offset`, `entries`).
  - `queue::SplitQueue::new(size: u16, mem: &mut [u8; 4096], phys: u64) -> SplitQueue` laying out descriptors, available and used rings in one page; `add(&mut self, chain: &[Buf { addr: u64, len: u32, write: bool }]) -> Option<u16 /*head*/>`; `publish(&mut self)` (writes `avail.idx` after a release fence); `take_used(&mut self) -> Option<(u16, u32)>`; free-list reuse; `desc_phys()`, `avail_phys()`, `used_phys()`.
- Produces (`fudebako`, PCI path): enumerate buses 0–255; for a `pci:VVVV:DDDD` match, size BARs (decoding off while sizing), `mmio_create` each memory BAR, `dma_create` (keep it; pass a `WRITE | TRANSFER` duplicate), one `IRQ_MSI` interrupt, MSI-X enable (capability control bit 15, function mask clear), then the **virtio reset** of spec §13.1 (a short-lived `Mmio` mapping of the common configuration, `device_status = 0`, read back until 0 within 100 ms; on first start and before every restart), and only then command register `|= 0x0006 | 0x0400`. On the driver's exit: close its DMA handle **before** anything else, then the rest. `List` shows the device as `00:03.0 1af4:1042`.
- Produces (`virtio-blk`): spec §13.5. Reset (status 0), ACKNOWLEDGE, DRIVER, negotiate `VERSION_1` (+ `FLUSH`, `RO` when offered), FEATURES_OK and check it, queue 0 of `min(64, queue_size)`, MSI-X entry 0 from `DeviceInfo.msi` with `queue_msix_vector = 0` read back, `config_msix_vector = 0xFFFF`, DRIVER_OK. The block protocol (at most `BLK_MAX_CLIENTS` clients, `OnOpen { BUSY }` beyond; per client at most 16 requests in flight and 8 attached objects; `offset` a multiple of 512 and the range inside the object, else `Invalid`; requests that do not fit in the queue wait in a FIFO; `ATTACH_VMO` pins through `Dma`, `DETACH_VMO` and connection close unpin, after that client's requests in flight complete); one request = header descriptor, data descriptor(s) one per page of the client's object range, status descriptor (headers and status bytes in a driver-owned pinned page). `IO` status on a device error; `Invalid` on a range past the disk or more than `MAX_SECTORS_PER_IO`. Logs `virtio-blk  blk0: N sectors of 512 bytes`. Publishes `blk`.
- Produces (configs): `[driver virtio-blk]`, `match = pci:1af4:1042`, `publish = blk:/dev/blk0`, `limits = max_priority:20 frames:1024`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-virtio`): capability parsing on a recorded configuration-space image of QEMU's `virtio-blk-pci,disable-legacy=on` (record it with `pci_config_read` in this task and keep it as a test fixture); `SplitQueue` with a fake device: 64 requests added, completed out of order, descriptors reused, the ring index wrapping past 65 535; `add` on a full queue → `None`.
  - `selftest` gains:
    - `disk_info`: `GET_INFO` → 8192 sectors, 512 bytes, not read-only;
    - `disk_read`: sector 7 reads `SUMI` + `7u32`;
    - `disk_write_flush`: write a pattern to sector 100, `FLUSH`, read it back;
    - `disk_rules`: `offset = 100` → `Invalid`; with 8 connections open, a ninth open → `BUSY`; 16 reads of 64 KiB in flight on one connection (more than the queue holds at once) all complete correctly;
    - **Review Focus 3**, `blk_driver_restart_mid_io`: issue 16 reads of 64 KiB without waiting, `Restart { name: "virtio-blk" }` on `/svc/devices`, collect replies (each is a success or the connection closes), reopen with `open_wait("/dev/blk0", 10 s)`, read sector 7 correctly; `List` shows a restart count of 1.
- [ ] **Step 2:** Run `cargo test -p sumi-virtio` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5:** Commit (`feat: virtio-blk driver; PCI devices in fudebako`).

### Task 14: The demo, soak and documents

**Files:**
- Create: `user/devdemo/{Cargo.toml,src/main.rs}`
- Modify: `user/conf/services.conf` (add `devdemo`), `Cargo.toml`, `xtask/src/{user.rs,main.rs}`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`, `docs/superpowers/specs/2026-12-06-os-design.md` (§7 item 6: a "done" note), module docs touched by the phase

**Interfaces:**
- Produces (`devdemo`): `open_wait` on `/dev/kbd0`, `/dev/mouse0`, `/dev/blk0` (10 s each); logs `devdemo  blk0: 8192 sectors, sector 0 "SUMI…"`; `call`s `/svc/echo` and logs `devdemo  echo replied "ping"`; then loops forever on one port, logging `devdemo  key <name> down|up` for each key (a small usage → name table for letters, digits, Enter, Space, Shift, Ctrl, Alt, arrows; `0x…` otherwise) and, at most every 500 ms, `devdemo  mouse dx dy, buttons b` summed over the interval.
- The follow-ups file:
  - closes the phase 6 items (W^X, root job, `call`, duplicate names) with their commits;
  - moves on, with the spec's reasons: buffered serial → phase 16; job suspend → phase 7; and the new items of spec §16;
  - records anything the reviews deferred, and every phase 5 item handled or moved by the pre-flight.

- [ ] **Step 1:** No new failing test: this task adds no logic. The normal boot is the check.
- [ ] **Step 2: Implement** `devdemo` and the config line.
- [ ] **Step 3: Boot check.** The normal boot check (Task 7's `run_until`) now also expects (`devdemo`, `blk0: 8192 sectors`) and (`devdemo`, `echo replied`). Then by eye, `cargo xtask run` (or `screenshot`): the boot log shows the `acpi`, `initrd`, `ma`, `fudebako` (both devices), `virtio-blk` and `devdemo` lines; typing in the QEMU window logs keys; moving the mouse logs movement.
- [ ] **Step 4: Soak.** Run `cargo xtask test` 5 times in a row (in the background; it is slow). Expected: 5/5 PASS. Record any failure with its serial capture and fix it before going on.
- [ ] **Step 5:** Commit (`feat: devdemo; phase 6 follow-ups closed`). **Milestone B is complete.**
