# Sumi invariants

The rules that must always hold for Sumi to be correct and safe, in one place. Each entry is meant to be read on its own: it says the rule in plain words, why it matters, where the code enforces it and what checks it. You should not need to open another file to understand an entry; open the code only to verify it.

**As of:** phase 7a closed (Task 9: the Words below for the log ring, log source, log reader, stream, suspend token and framebuffer object; every entry 7a touched checked against its function and test) on `phase7`, 2026-12-08, on top of phase 7a Task 8 and its three fix rounds (a kill is raised to level 32 before it begins the ending and runs to its end there, and an exiting thread stays at 32: S11, L7; job suspend tokens: J12; S11, L5, L6 amended; a suspend IPIs each core once instead of walking threads, a kill takes a process's threads in batches, and a children walk resumes after the child it holds: J12, S11, L6, L7) on `phase7`, 2026-12-08, on top of Task 7 (the stream object, which pipes are built on: C6; L5, L6, L7 amended) on `phase7`, 2026-12-08, on top of Task 6 (the panic page, `sumi.panic=`, the restart paths and the report kept across a warm restart: B13; B1, B4, B6, B8, B9, B11 amended) on `phase7`, 2026-12-08, on top of Task 5 and its fix round (the framebuffer object: a display manager claims the screen and the kernel takes it back: B12; B8, B3, X3, X4 amended; the claim ends exactly once, the take-back asserts interrupts on, and no byte past the framebuffer memory is mapped: B12) on `phase7`, 2026-12-08, on top of Task 3b (jobs own their slab pages, charged whole pages through charging scopes with headroom: J1, J2, L6, L7, trust assumption 9) and its fix round (the kernel-stack free list reserved up front and no infallible block above a page left: J2; a dead job's reserve given back at its death: J9, L7) on `phase7`, 2026-12-08, on top of Task 4 and its fix round (the kernel log ring, levels, tags and log readers: B10, B11, B3, L6, S13; one time per message and process names refused with control characters: B10, B4, L6) and Task 3 (a bounded kernel heap: L7, L6, B4; jobs charged the heap's rounded block size: J1) and `5fa61bf` (Task 2: `mizu`, `bunchin`, `ma`, `fudebako` are now `init`, `supervisor`, `nsd`, `devd`); the hardening round (`b282fe1` and the final review fix wave) and phase 6 (`72d1c96`) came before. Line numbers drift; the function name is the stable anchor.

**Running the checks.** Host tests (the `crates/sumi-*` and xtask) run with `cargo test`, never `cargo test --workspace`. `cargo xtask test` runs them and then every ktest and boot in QEMU: since `2376f42` its boots run in parallel, at most 3 at once (`--jobs <n>`; `--jobs 1` runs them one after another), each reporting its time. One ktest runs alone with `cargo xtask ktest <name>`, and `--repeat <n>` runs it n times in one boot, which is how the race tests named below were repeated.

**Status words**

| Status | Meaning |
|---|---|
| **tested** | enforced in code, and a test aims at it |
| **untested** | enforced in code, nothing checks it |
| **measured** | a margin, not a proven bound: a test or the harness measures and logs it, nothing asserts it |
| **convention** | holds only because the code is written that way; no check, no test |
| **design** | in a spec, not built yet |

**Keeping this list.** A phase is not done until this file matches the code: every spec adds its invariants here, every plan says which entries its tasks build or change, and a review checks the statuses. An entry is removed only when its rule is deliberately dropped, with the reason in the commit.

---

## Words used below

- **Handle**: a number a process uses to name a kernel object, valid only in that process's own handle table. Each handle carries **rights** (READ, WRITE, MAP, EXECUTE, DUPLICATE, TRANSFER, WAIT, INSPECT, MANAGE, SPAWN, HARDWARE, APP…). Without a handle a process cannot name an object at all.
- **Job**: a node in a tree of resource containers. Every process is in exactly one job; a job's limits and counters cover everything below it. The **root job** is the top. A job's limits are **caps** (the most it may use); its **reserves** are below them.
- **Reserve**: a guaranteed minimum of frames or kernel bytes for a job, beside its cap. It is claimed at the job's parent, and passed up the tree, when the job is made (refused if it does not fit), so nothing outside the job can take it and a charge inside it never fails (J9). A job's **claim** is its own charges plus, for each child, the larger of the child's claim and the child's reserve; *usage* is still what it really uses.
- **Memory object (VMO)**: a fixed-size set of pages that can be mapped into one or more address spaces. A **physical** memory object names device memory (MMIO) instead of RAM.
- **Channel**: a pair of connected **ends**. A message is bytes plus handles. The kernel writes a **stamp** (sender pid, app, uid, gid, groups) on every message.
- **App**: a group of jobs counted as one client by services. A job is made either as a new app (its id is the app's id) or inside its parent's app; the root job is an app. Starting one needs the APP right on the parent job's handle.
- **Port**: a queue of **packets**. `wait_async` asks for one packet in a port when an object raises a **signal** (readable, peer closed, exited, signaled…). That request is an **observation**.
- **Level**: a thread priority. User threads use 0–31; the kernel's own threads run at 32.
- **Deferred-work thread**: one kernel thread per core (`deferred`, at level 32) that does the work interrupts used to: it takes due timers off its core's timer queue, fires them, posts interrupt objects, wakes waiters and drops what that took a reference to, with interrupts on and in bounded batches (S13). The tick and device interrupts only look, mark and wake it.
- **IrqSpinLock**: a spin lock that keeps interrupts off on its core while held. **Mutex**: the kernel's sleeping lock (used for address spaces).
- **Hardware authority**: the one kernel object whose HARDWARE right allows creating interrupt, I/O-port, MMIO and DMA objects.
- **Services** (phase 6): `init` = the first process and root supervisor; `nsd` = the namespace service that resolves paths; `supervisor` = the program that supervises one `[supervisor]` node; `devd` = the device manager that starts drivers.
- **View**: a root directory in `nsd`, what one process (or group) can see. A process's `ns` handle is a connection to its view's root. The **system view** is the only one anything is bound into.
- **Mount**: a node in `nsd`'s tree that forwards every open at or below it into a channel to another server. A mount whose channel is gone is **dead** until it is bound again.
- **Node connection**: a connection opened with the `NODE` flag. It speaks only the directory protocol, and it is what gets bound as a mount.
- **`outgoing`**: a service's mount connection, the server end its supervisor bound into the namespace before starting it. Only `nsd` holds the other end, so opens arrive there forwarded by `nsd`.
- **Scope holder**: a connection to the system view that carries a bind scope, a path it may bind below: init's admin connection (`/`), and the ones init gives supervisors (`/svc`) and the device manager (`/dev`).
- **Deposit**: memory `nsd` takes from a client's quota, charged to the client's job, to pay for a view the client derived. It is freed with the view.
- **Pool**: a share of `nsd`'s handle table or heap set aside for one kind of requester: clients, init's admin connection, or the other scope holders.
- **Log ring**: the kernel's one record of every log line, kept in a static ring of 512 slots (a level, a tag, a sequence number and a text each), where a new record overwrites the oldest and a reader sees a gap, never a torn record.
- **Log source**: the kernel object that lets its holder make log readers; the kernel gives it only to init, which passes it on only to children the config grants it.
- **Log reader**: a kernel object with its own cursor into the log ring, made from a log source (at most 16 alive in the system), that returns the records it has not yet seen and signals when there are more.
- **Stream**: a kernel object holding a bounded ring of bytes with a write end and a read end, which pipes are built on; its reader sees end of input only after every write handle is gone.
- **Suspend token**: a handle to a job made by `job_suspend`; the job's threads run no user code while any token is open, and they resume when the last one closes.
- **Framebuffer object**: the memory object a display manager claims to draw on the screen; the kernel stops drawing while it is claimed and takes the screen back when the object dies.

---

## 1. Handles and rights

**H1. Nothing acts on an object without a handle that has the right.**
Every system call that touches a kernel object names it by a handle in the caller's own table, and fails unless the object has the expected type and the handle holds the needed rights. The only calls without a handle act on the caller itself or charge only its own job (exit, yield, clock, the `*_create` calls).
*Why:* otherwise any program could reach anything, and giving a child fewer handles would not limit it.
*Where:* `lookup` kernel/src/user/syscalls/mod.rs:174; `HandleTable::get` kernel/src/object/handle.rs:141.
*Checked by:* `handle_rules`, `chan_rules` (wrong types), `vmo_rules`, `get_checks_rights`. **tested**

**H2. Rights only shrink.**
Duplicating needs DUPLICATE and can only keep or drop rights. Moving a handle through a channel or into a spawn keeps its rights exactly. No call adds a right (the only `grant` exists in test builds). A new job's handle gets APP only if the parent's handle had it (`APP_JOB_RIGHTS`, else `JOB_RIGHTS`), so a handle without APP never leads to one with it, however deep its holder nests jobs.
*Why:* a narrowed handle (read-only, no INSPECT, no APP) could otherwise be widened back.
*Where:* `duplicate` handle.rs:204; `job_create` kernel/src/user/syscalls/job.rs:41.
*Checked by:* `duplicate_never_adds_rights`, `handle_rules`, `chan_rules`, `authority_rules`, `job_rules` (checks 33–35: a job made through a handle without APP has none, and cannot start an app). **tested**

**H3. A closed handle value never names anything again.**
A value is 64 bits: `slot + 1` in its low 16 bits, the slot's 47-bit generation above them, and bit 63 always clear (H8). Freeing a slot bumps the generation. A slot that runs out of generations is retired for good, as a backstop only: at a million messages a second, each carrying 16 handles its server closes, one group of 16 slots lasts about 4.5 years, and the whole table centuries. Value 0 is never valid.
*Why:* a stale value would otherwise reach whatever object later took the slot.
*Where:* `Handle::new` crates/sumi-abi/src/lib.rs:780; `slot`, `remove` handle.rs:128, :183.
*Checked by:* `slot_is_reused_with_a_new_generation`, `slot_is_retired_when_its_generation_runs_out`, `generation_passes_19_bits`, `high_generation_values_survive_the_result_path`, `handle_rules`, `selftest` `garbage_handles` (`nsd` closes 65 536 garbage handles and still opens `/svc/echo`). **tested**

**H4. A handle table is bounded and paid for.**
At most 4096 slots (retired ones count). A full table is `NoMemory`, never a panic. Each growth step is charged to the process's job before it is allocated.
*Why:* a process could otherwise exhaust kernel memory or panic the kernel by opening handles.
*Where:* `insert`, `reserve_one` handle.rs:83, :112.
*Checked by:* `table_is_bounded_without_a_panic`, `table_growth_is_charged`. **tested**

**H5. Sending a handle moves it, needs TRANSFER, and is all or nothing.**
A handle sent in a message or passed to a spawned child leaves the sender's table. Every listed handle must exist, hold TRANSFER and appear once; if any check fails, none moves.
*Why:* a failed send could otherwise lose or duplicate a capability.
*Where:* `write_keeping` kernel/src/object/channel.rs:422; `check_listed` kernel/src/user/syscalls/process.rs:41.
*Checked by:* `failed_write_is_atomic`, `spawn_moves_handles_atomically`, `chan_rules`, `spawn_rules`. **tested**

**H6. When a handle leaves a table, every wait through it ends.**
Closed, moved into a message, passed at spawn, or dropped when its process ends: threads blocked through that handle wake with `BadHandle`, its observations are cancelled, and a packet already queued but unread is taken back out of the port, all before the call that took the handle out returns. Waits hold no reference that keeps the object alive.
A close cancels under the table's lock (one handle, one walk). A message or a spawn takes its handles out under the lock and cancels after letting go of it, handle by handle, as a process's teardown does (L7): no observation can be made through a handle once it has left the table (`observe` holds the table's lock from its check to its link, and a handle value is never reissued), so the cancel still finds them all. Until the moving call returns, another thread of the sender can read a packet for a moved handle from its port; it could while the cancels ran under the lock too, as a port read takes no table lock, but now it can also after a table operation of its own has seen the handle gone. The cancels now run with interrupts on, so the moving thread can be preempted among them and the window lasts as long as the call, which the sender can stretch (by keeping that thread off every core with its own threads of higher level). What it can learn there is signal bits only, of an object it has given away: at most one packet per observation still live (at most 64 per handle), with a key and signals, never a handle or a right. Only on the message path: a spawned child starts after `move_out` has cancelled everything, so nothing of it can change meanwhile.
*Why:* otherwise a closed object stays alive because of a waiter, or a port reports on an object the process no longer holds.
*Where:* `wake_waiters_of`, `cancel_observers`, `handle_left` kernel/src/object/wait.rs; `close_handle` kernel/src/user/process.rs; `write_from` kernel/src/user/syscalls/channel.rs; `move_out` kernel/src/user/syscalls/process.rs.
*Checked by:* `close_wakes_waiter`, `close_port_while_waiting`, `close_races_port_wait`, `wait_one_through_closed_timer_handle`, `port_rules`, `port_close_wakes_in_batches` (256 takers through one handle all end with `BadHandle`), `moving_handles_cancels_outside_the_table_lock` (every observation of 16 moved handles, then of 64, is gone when the call returns). **tested**

**H7. Only a process's spawner can read its memory.**
Reading another process's memory needs INSPECT on a handle to it. Only `spawn` returns such a handle, and only to the spawner. Opening a process through a job never gives INSPECT, and uid 0 grants nothing. The one exception is the debug authority, which exists only when booted with `sumi.sip=off`.
*Why:* root or a job holder could otherwise read a secret-holding service's memory (the future keyring).
*Where:* rights constants sumi-abi lib.rs:607–618; INSPECT check syscalls/process.rs:266; `authority::init` kernel/src/object/authority.rs:125.
*Checked by:* `authority_rules`, `no_debug_authority_by_default`, `debug_authority_reads_any`. **tested**

**H8. A handle value never sets bit 63, so it is always a non-negative system call result.**
A value holds 16 bits of slot and 47 of generation (16 + 47 = 63, asserted at compile time), and a slot's generation never passes 2^47 − 1. A system call returns its result in RAX, where a non-negative value is a value and a negative one an `Error`: a call that returns a handle, even at the largest generation, is never read as an error. Coming in, any 64-bit value is taken as an argument; one with bit 63 set names nothing (`BadHandle`).
*Why:* a handle that read as an error would be lost: the caller would see a failure while the handle sat in its table.
*Where:* `Handle::new` and the `const` assertion after `impl Handle` crates/sumi-abi/src/lib.rs:780, :806; `result_to_rax` kernel/src/user/syscalls/mod.rs:142.
*Checked by:* `largest_handle_value_is_non_negative` (host), `high_generation_values_survive_the_result_path`. **tested**

## 2. Identity

**I1. The stamp cannot be forged.**
The kernel builds each message's stamp from the writing process's own pid and identity; the sender supplies only payload. Kernel-sent messages carry pid 0, which no process has.
*Why:* services decide permissions from the stamp.
*Where:* syscalls/channel.rs:94; `stamp` kernel/src/user/identity.rs:45.
*Checked by:* `chan_rules` (stamped pid = spawned pid; stamp-shaped payload stays payload), `stamp_carries_groups`. **tested**

**I2. Identity is fixed at spawn.**
A child inherits its spawner's identity, and gets a different one only if the spawner holds the identity authority (given to init) with SPAWN_AS. Nothing changes a running process's identity.
*Why:* otherwise any program could make root-stamped requests.
*Where:* `spawn_identity` syscalls/process.rs:183; set once in `Process::new` process.rs:251.
*Checked by:* `spawn_as_sets_identity`, `authority_rules`, `spawn_rules`. **tested**

**I3. Pids are never reused during a boot.**
64-bit, from a counter that only goes up.
*Why:* a stamped pid or `kill <pid>` could otherwise hit a later, different process.
*Where:* `next_pid` kernel/src/user/mod.rs:339.
*Checked by:* `pids_never_repeat`. **tested**

**I4. The stamp carries the sender's app.**
Every stamp holds the app of the sender's job (`Stamp::app`, beside its pid); a kernel-sent message carries app 0, as it carries pid 0. Services count their allowances by it (N5, N7), so it is as unforgeable as the pid (I1). `on_behalf_of` carries the client's app the same way, and is trusted only where N4 says.
*Why:* allowances counted per process are escapable by starting more processes; the app is what the kernel knows about a program as a whole (hardening spec §4.6).
*Where:* `Identity::stamp` kernel/src/user/identity.rs:45; `channel_write` syscalls/channel.rs:72 (`process.job.app()`); `Open` crates/sumi-proto/src/dir.rs.
*Checked by:* `stamp_carries_the_app` (a process in a job inside app A is stamped with A's id and its own pid), `chan_rules` (check 8), `dir_open_carries_the_app`, `selftest` `drivers_in_devd_app`. **tested**

## 3. Channels and streams

**C1. Messages and queues are bounded.**
A message holds at most 64 KiB and 16 handles; each end's inbound queue at most 64 messages. Beyond that a write returns `Invalid` or `ShouldWait`; nothing queues without bound.
*Why:* a sender could otherwise exhaust kernel memory through IPC.
*Where:* `Message::new` channel.rs:228; queue-full check :475.
*Checked by:* `chan_rules`, `chan_storm`. **tested**

**C2. Writes and reads are all or nothing (the commit-point rule).**
A write queues the whole message with all its handles, or leaves everything with the writer. A read moves the handles into the reader's table and copies the result out, and only when both succeed does the message leave the queue. If the reader's table is full or its buffer faults, the message stays whole at the head.
*Why:* a fault or a sibling thread unmapping the buffer could otherwise lose a message and the capabilities in it.
*Where:* `write_keeping`, `take` channel.rs:422, :536; `channel_read` syscalls/channel.rs:168.
*Checked by:* `read_is_all_or_nothing`, `channel_read_fault_keeps_message`, `chan_rules`. **tested**

**C3. A channel end has exactly one holder and never owns itself.**
Ends never carry DUPLICATE, so each lives in one place: a handle table or a queued message. A write that would put an end into its own queue, directly or through a chain of queued ends, is refused, as are chains deeper than 64. Nested ends are torn down without recursion.
*Why:* a self-owning end leaks forever; deep nesting could overflow the kernel stack.
*Where:* cycle check channel.rs:460; `owner_chain` :849; `teardown` :872.
*Checked by:* `channel_cycles_do_not_leak`, `deep_nesting_drops_without_recursion`. **tested**

**C4. Closing an end delivers what was sent, then reports peer-closed.**
What an end wrote before closing stays queued for the peer; the peer reads all of it and only then sees PeerClosed. Writing to a closed peer is `PeerClosed`.
*Why:* messages sent just before a crash would otherwise vanish.
*Where:* `close`, `Drop for End`, `signals` channel.rs:653, :674, :760.
*Checked by:* `write_then_close_is_delivered`, `wait_wakes_on_peer_close`. **tested**

**C5. Queued messages are paid for by the job that created the channel.**
Whichever end wrote it, a queued message is charged to the creator's job until read or until the channel dies. A write fails `NoMemory` if that job is at its limit or killed.
*Why:* a client that never reads replies would otherwise make the service's job pay.
*Where:* `Message::new` → `charge_live(end.creator())` channel.rs:233.
*Checked by:* `message_charged_to_creator`, `message_is_charged_until_read`. **tested**

**C6. A stream moves bytes in order, never more than its ring holds, and its reader sees end of input only when every write handle is gone.**
A stream (the kernel object pipes are built on) has two ends; each direction is a ring of exactly 65 536 bytes (`STREAM_CAPACITY`), each ring a 64 KiB heap block of its own, charged with the rest of the stream to the job that created it until both ends are gone (`NoMemory` at creation if the job has no room; nothing stays charged then). A write puts in as much as fits and returns the count (`ShouldWait` when the ring is full, `PeerClosed` once the reader is gone); a read takes what is there, in the order it was written (`ShouldWait` when empty and the writer lives). Ends carry DUPLICATE: an end dies only when its last handle closes, wherever its duplicates went (another process, a message), and only then does its peer assert `SIG_PEER_CLOSED`; a reader reads everything written before it gets `PeerClosed`. The readers of one ring take turns (a sleeping Mutex), and a round's bytes leave the ring only once their copy to the caller succeeded, so a read that faults loses nothing (the count already delivered, or `Fault`); the writers of one ring take turns the same way, so a write that faults publishes nothing of that round, and one call's bytes are never interleaved with another writer's. Bytes move in rounds of at most 4 KiB through a kernel buffer, the user copy outside the ring's spinning lock (L7), and one call moves at most one ring's worth: what the ring held or had room for when it began (at most 16 rounds, so a turn is always given back soon).
*Why:* a pipe whose reader saw end of input while another duplicate of the write end still ran would drop that writer's output; an unbounded ring would let a writer exhaust the kernel heap; a read that consumed before its copy faulted would lose bytes (W3's rule for ports, applied to streams).
*Where:* `create`, `End::write_with`, `End::read_with`, `signals`, `Drop for End` kernel/src/object/stream.rs; `stream_create`, `stream_write`, `stream_read` kernel/src/user/syscalls/stream.rs.
*Checked by:* `stream_rules_hold` (ring 3 `stream_rules`: 100 000 bytes in order with the writer waiting for `SIG_WRITABLE`; 70 000 bytes into an empty ring write 65 536, then `ShouldWait`; reading 10 lets exactly 10 in; end of input after the last bytes; `PeerClosed` to a closed reader; an end narrowed to one direction gets `AccessDenied` for the other; `flags` 1 is `Invalid`; a faulting read keeps the bytes; `wait_async` posts after a write), `stream_eof_after_every_writer` (Review Focus 3: the write end duplicated into two `streamwriter` processes; no end of input after the first exits, all 2000 bytes, then end of input; and both writing at once), `stream_charged_to_creator` (kernel bytes rise by at least 2 × 65 536, exactly the pages held, and return to the start), `stream_refused_without_room`, `stream_moves_bytes_in_order` (partial writes and wrap-around), `stream_fault_loses_nothing`, `stream_call_bounded_by_one_ring`. **tested**

## 4. Memory

**M1. A physical frame is handed out once and freed once.**
The frame allocator manages only memory the bootloader marks usable. A double free, or freeing a frame it does not manage, panics.
*Why:* one frame with two owners breaks every isolation guarantee.
*Where:* `init`, `free_frame` kernel/src/mm/pmm.rs:18, :68.
*Checked by:* `pmm_double_free_panics`, `pmm_alloc_free_roundtrip`. **tested**

**M2. New user pages are always zeroed.**
*Why:* a process would otherwise read what a previous owner left behind.
*Where:* `fill` kernel/src/object/memory.rs:230; `map_new` kernel/src/mm/vmm.rs:410.
*Checked by:* `vmo_rules` (pages come out zeroed). **tested**

**M3. A user address space never touches the kernel half.**
User spaces map and unmap only below `USER_TOP`, share the kernel half unchanged, and free only their lower half on teardown. The raw `map`/`unmap` panic if used on a user space.
*Why:* user code could otherwise map over kernel memory, or teardown could free kernel page tables.
*Where:* vmm.rs:445 (`map` assert), :463, :514, :721 (`Drop`).
*Checked by:* `user_space_maps_only_below_user_top`, `user_space_shares_kernel_half`. **tested**

**M4. Nothing is freed while a core may still translate to it.**
Unmapping, rolling back a failed map, freeing a kernel stack and tearing down an address space all shoot the range out of the TLB on every core that has it loaded, and only then free frames or drop references. A core joins an address space's active-core set before loading it.
*Why:* a stale TLB entry on another core would reach a frame now owned by someone else.
*Where:* `unmap_object`, rollback in `map_object`, `Drop` vmm.rs:639, :621, :721; `switch_to` vmm.rs:292; `shootdown` kernel/src/arch/x86_64/tlb.rs:159; `kstack::free` kernel/src/mm/kstack.rs:123.
*Checked by:* `user_unmap_shoots_down`, `crossed_shootdowns`, `contended_shootdowns`. The rollback path in `map_object` has no multi-core test. **tested** (rollback **untested**)

**M5. A memory object lives while any handle, mapping or DMA pin holds it.**
Each mapping and pin holds a reference; unmapping never frees the object's pages; the frames go only when the last handle, mapping and pin are gone. Objects never change size.
*Why:* a mapping or a device could otherwise point at freed frames.
*Where:* `MappedObject`, `Pinned`, `Drop` memory.rs:540, :520, :491.
*Checked by:* `object_dies_with_its_last_mapping`, `vmo_rules` (a mapping outlives every handle). **tested**

**M6. No memory is writable and executable at once (W^X), in one space or across several.**
No mapping is both writable and executable. An object that is writable anywhere, being written by the kernel, or pinned for DMA cannot be mapped executable; an object executable anywhere cannot be mapped writable, written by the kernel, or pinned. The check and the count are one step under the object's lock. ELF segments marked W+X are rejected. Outside test builds no handle carries EXECUTE.
*Why:* code could otherwise be injected into memory some process executes, including through a device.
*Where:* `mapped`, `pin`, `writer` memory.rs:316, :339, :356; crates/sumi-elf/src/lib.rs:132.
*Checked by:* `wx_across_mappings` (`wx_rules`), `object_wx_across_spaces`, `dma_pinned_not_executable`. **tested**

**M7. The kernel touches user memory only through checked copies.**
Every access goes through `copy_in`/`copy_out`, which refuse ranges not below `USER_TOP`, use only the caller's own address space, and turn a fault into `Fault` instead of a panic. Any other kernel fault still panics. SMEP, SMAP and CR0.WP are on; a core whose SMAP support differs from core 0's runs no threads. Every trap clears `RFLAGS.AC` so SMAP cannot be left off.
*Why:* a hostile pointer could otherwise make the kernel read or write kernel memory, or crash it.
*Where:* `user_range`, `fixup` kernel/src/arch/x86_64/uaccess.rs:124, :112; kernel/src/user/usercopy.rs:49; `enable_smep_smap` arch/x86_64/mod.rs:30; AC clear trap.rs:183.
*Checked by:* `uaccess_copies_and_faults`, `smap_blocks_kernel_access_to_user_memory`, `kernel_fault_outside_uaccess_still_panics`, `bad_ptr`. Without CPU support for SMAP/SMEP the kernel only warns. **tested**

## 5. Jobs, quotas and process lifetime

**J1. Every kernel allocation for a process is charged first, to its job's claim and every ancestor's usage, and released exactly once; at every instant the heap pages a job holds are at most its charge.**
Handle tables, channels, messages, memory, page tables, kernel stacks, threads, process slots, packets: each is charged before it is taken. Frames, process slots and threads are charged by `Job::charge`, whose `Charge` lives in the object and is released when it dies. Kernel heap is charged by the heap, in whole 4 KiB pages: a job owns the slab pages and blocks its objects are carved from (the page's side-table entry records its owner, so a free finds it in O(1)), and its per-class partial lists live in the job. What a system call allocates for a job it allocates inside a *charging scope* (`heap::charging`): the running thread's charge context (in its `Thread`, like Linux's `current->active_memcg`, so it survives preemption; an interrupt handler's allocations are the kernel's, `idt::dispatch` saving and clearing the context) names the job. The scope first charges the job its *headroom*, the most pages its allocations can make the job hold (a page per small object, the whole block for a larger one: the `*_HEADROOM` constants), through the normal claim walk, so `NoMemory` comes back before anything is built; a page that joins the job meanwhile is paid out of that charge, and the rest is released when the scope ends. A page that goes back to the buddy allocator releases its charge (after the heap's lock is let go), and only then lowers the job's page count. So **the pages held for a job are at every instant at most its charge**, a job within its cap pins at most its cap however it frees and keeps objects (the attack of freeing all but one object per slab page is closed), and Σ charges ≤ the root's cap (56 MiB) < the heap (64 MiB) − the kernel reserve (J2). A scope that outruns its headroom is a kernel bug: the rest is charged anyway (forced past the cap), counted (`heap::overruns`), and the scope fails with `NoMemory`; the ktest harness fails any test after which the count is not 0. A job's pages hold one reference to it while it has any page, so a job lives, and pays, until its last object is freed, wherever that object has gone (a message in another job's queue stays on its sender's page and charge); the last page hands that reference to the deferred-work thread (`heap::release_jobs`), so `Job::drop` never runs inside a free. Usage is page-granular (`job_usage`, `job_info` say so): a job's first small object of a size takes a page, the next ones in it nothing; its pages of a size are never more than its peak live objects of that size in block units, rounded up to pages. `job_create` refuses a kernel-bytes cap below `JOB_KERNEL_BYTES_MIN` (64 KiB, `Invalid`). The kernel's thread table holds every job's threads, so its pages are the kernel's and each user thread's job pays a byte share of it (`THREAD_TABLE_SHARE`). A charge raises the job's *claim* (its direct charges plus, for each child job, the larger of the child's claim and the child's reserve, or its claim alone once it is dead, J9) and passes up only what the job's larger-of rises by, stopping at the first level that passes nothing; at every level reached the claim must stay within that job's cap (the root's is the pool). The walk is a check pass, then an apply pass, both under one global leaf lock (`job::ACCOUNTS`, an IrqSpinLock, at most 33 levels each), so a refusal changes nothing and the call returns `NoMemory`. The *usage* (real use, what `job_usage` reports) is then raised at every level to the root; a claim is never below the usage, so a cap holds both. A release walks the same way down.
*Why:* one job could otherwise exhaust the machine or panic the kernel on out-of-memory. Charged per object, a job kept one object per slab page and pinned about ten times its charge (1 863 680 bytes of heap for 187 008 charged under a 256 KiB cap), so two jobs at the default share could exhaust the heap and the next infallible allocation panicked the kernel. A per-level compare-and-swap could not undo a raise when a higher level refuses, since the larger-of makes what a level passes up depend on where it stood.
*Where:* `Job::charge`, `raise`, `raise_claimed`, `lower_claimed`, `heap_reserve`, `heap_force`, `heap_release`, `Drop for Charge`, `new_child` (the minimum cap) kernel/src/object/job.rs; `charging`, `charging_live`, `scope`, `ChargeContext::draw`, `Heap::join`, `leave`, `release_later`, `release_jobs`, `KernelHeap::dealloc` kernel/src/mm/heap.rs; every `*_HEADROOM` (beside its object), `Message::headroom`, `copy_image`, `heap_headroom` (memory objects), `HandleTable::reserve_one`, `user_thread_headroom`.
*Checked by:* `heap_pinned_within_the_charge` (the attack: a job under a 256 KiB cap, in each class from 16 to 2048 bytes, allocates to its cap and frees all but one object per page: 262 144 bytes charged, 262 144 of pages held, 262 144 of heap pinned; before, 1 863 680 pinned for 187 008 charged), `parked_scopes_stay_within_the_charge` (12 threads on four cores in scopes of 8 pages, and nested ones of 4, on a 128 KiB job, asleep and preempted mid-scope: 450 000 samples of the heap taken never pass the cap, many scopes refused, no overrun), `scope_past_the_cap_takes_nothing` (a channel one page short of its headroom: `NoMemory`, charge and free bytes unchanged), `message_outlives_its_job`, `killed_jobs_leave_nothing_uncharged`, `kernel_cap_below_the_minimum_is_refused` (and `job_rules` check 39 from ring 3, and sumi-config's `kernel_cap_below_the_minimum_is_refused`), `charges_reach_ancestors`, `limit_fails_cleanly`, `sibling_unaffected`, `spawn_then_exit_restores_usage`, `exit_releases_everything`, `claimed_passes_only_the_excess`, `concurrent_charges_keep_claimed_exact` (four cores, 40 000 charge/release pairs at four jobs with reserves: every claim and usage back where it started), `charges_cover_the_heap_taken` (a job filled to a 1 MiB cap with messages of 2049, 4097, 129 and 600 bytes holds no more heap than it is charged), and the harness's overrun check after every test. **tested**

**J2. The kernel keeps a reserve no user can take.**
The root job's limits are the kernel heap minus 8 MiB and the free frames at boot minus 1024. Every job's heap pages are within its charge (J1), so jobs together hold at most 56 MiB of the 64 MiB heap; the 8 MiB left covers only what the kernel allocates outside any charging scope (boot, kernel threads, interrupt handlers, the deferred-work thread, global structures grown for a scope through `heap::for_kernel`, and the log readers, at most 16 small objects, B11), counted by `heap::kernel_bytes`. Measured: 24 KiB at the start of the ktests; across the suite, no test raised the kernel's own pages by more than 516 KiB but those that allocate outside scopes on purpose (the heap's own tests, up to 13.4 MiB; a 2 MiB copy of the ramdisk; `interrupts_off_budget`'s 2304 kernel threads and their test lists, 1.7 MiB).
*Why:* user actions could otherwise make the kernel's own allocations fail.
*Where:* `init_root` job.rs; `heap::kernel_bytes`, and the harness's per-test peaks (`ktest: kernel heap peak …`); `kstack::alloc` and `Slots::put_back` kernel/src/mm/kstack.rs; `heap::box_headroom`, `arc_headroom`; `fpu::init_core`.
No user call needs the kernel to get a block larger than a page that it cannot do without: jobs can scatter the free pages so that no larger block is left, so every growing kernel structure a user can reach either fails its call (`try_reserve`: the physical-range claims, message bytes and handles, ELF copies, memory-object frames, process names, handle-table slots) or is reserved up front (the kernel-stack free list's room for every slot handed out, reserved fallibly in `kstack::alloc` before a fresh slot, so freeing a stack never allocates), and every fixed-size object a call allocates fits a page (`heap::box_headroom` and `arc_headroom` assert it at compile time, an FPU save area at boot). The rest is sized at boot (per-core tables, boot handles) or intrusive (timer heap, futex buckets, the heap's own lists).
*Checked by:* the peaks are logged, not asserted (the 8 MiB is a margin, not a measured bound); `kstack_free_list_reserved_up_front` (the free list's room for every slot handed out: 0 of 28 before the fix, run alone); the compile-time asserts. **measured**

**J3. A killed job stays killed.**
Killing a job marks it and its whole subtree killed for good and kills their processes. After that no spawn commits into it, no child job is created under it, and charges from outside (quotas, messages) are refused. A spawn racing the kill is either killed by it or refused at commit.
*Why:* a process could otherwise escape `kill`.
*Where:* `kill`, `new_child`, `charge_live` job.rs:594, :298, :394; `check_job` process.rs:689.
*Checked by:* `job_kill_ends_subtree`, `kill_between_prepare_and_commit`. **tested**

**J4. The root job cannot be killed.**
`job_kill` on it is `AccessDenied`, whoever holds it.
*Why:* it would end every process, init included.
*Where:* `job_kill` kernel/src/user/syscalls/job.rs:109.
*Checked by:* `root_job_kill_denied`. **tested**

**J5. A job handle reaches only its own subtree, and spawning needs one with SPAWN.**
A program given no job handle cannot create processes. The job tree is at most 32 deep.
*Why:* process creation would otherwise be ambient, and job holders could reach unrelated processes.
*Where:* `job`, `job_open_process` syscalls/job.rs:16, :139; `find_process` job.rs:580.
*Checked by:* `spawn_needs_spawn_right`, `find_process_stays_in_the_subtree`, `job_depth_is_bounded`. **tested**

**J6. A failed spawn leaves nothing behind; a child gets only what it was given.**
Everything is built and charged first; only after the commit (the process handle is written out) do the listed handles leave the caller and the child start. The child's only handle is a read-only bootstrap channel whose one message holds what it was given.
*Why:* handles could otherwise be lost, charges leak, or a child reach things it was not given.
*Where:* `spawn` syscalls/process.rs:64; `prepare` process.rs:645.
*Checked by:* `spawn_moves_handles_atomically`, `spawn_fault_starts_nothing`. **tested**

**J7. A process ends once, honestly, and releases everything before it reports "exited".**
The first of exit, user fault, kill, or last thread exiting decides its status, and user code can only produce "exited". All its other threads are then killed; no new thread can start. Only when the last thread is reaped are its handles, address space and job place released, and then `SIG_EXITED` is raised.
What is back at once, for whoever sees `SIG_EXITED` on a process (or on a thread): everything the process and its threads were charged, but the process object itself (its `Arc`, its name and its exit signal), which lives while a handle to it, or to a thread object that holds it, remains, and goes when the last of those closes. The reaper lets go of each reaped thread before it raises that thread's signal, and of that signal before it raises the process's. Raising needs a reference to the signal (charged to the job), so the reaper takes one only while someone else still holds the object, and an object nobody else holds is dropped unraised (nobody could see it: `ExitSignal::raise_or_drop`); a holder that sees the signal and closes the object before the reaper has let go of its reference waits for it in the object's `Drop` (`ExitSignal::wait_for_raiser`, a few steps at the kernel level), so the close releases the object and its signal before it returns. Log readers are the kernel's, charged to no job (B11), so a notify holding one for a moment holds no charge. What comes soon after, not at once, by design: a port, or an interrupt object, that a deferred-work thread holds while it delivers to it is released when that delivery ends; and the reference to the job that its last heap page held is dropped by the deferred-work thread (`heap::release_jobs`), so `Job::drop` runs a moment later, which changes no usage. Tests of those wait with `ktest::settle_usage`; a test of a process's or thread's own charges asserts at once.
*Why:* a watcher could otherwise see "exited" while memory is still charged, or a thread run user code after its process's status is set. A supervisor that sees a child exit, closes it and reads `job_usage` must find the job's usage back where it was.
*Where:* `begin_ending`, `thread_reaped`, `release`, `Drop for Process` kernel/src/user/process.rs; `reap` kernel/src/sched/mod.rs; `Drop for Thread` kernel/src/sched/thread.rs; `ExitSignal::raise_or_drop`, `ExitSignal::wait_for_raiser` kernel/src/object/wait.rs; `LogReader::new` kernel/src/object/log.rs.
*Checked by:* `exit_and_kill_are_distinguishable`, `create_racing_exit`, `exit_while_sibling_in_syscall`, `exit_releases_everything`, `exit_seen_with_charges_released` (a ktest pause holds the reaper asleep right after it raises a killed process's signal; the test sees `SIG_EXITED`, closes the process and reads the usage at once: 0, where before the fix 8192 bytes, the process's and the thread's exit signals, stayed charged until the reaper woke), `kill_by_handle` (the usage is 0 right after the close; it had polled for it for up to 5 s), `log_readers_capped` (16 readers made inside a process's charging scope charge it nothing). **tested**

**J8. A quota charges only the job that made it, and never beyond its limit.**
A quota handle lets its holder (a service) create memory charged to the quota's job (the client's). `quota_create` works only for the caller's own job; pages are reserved by compare-and-swap so use never exceeds the maximum.
*Why:* a service could otherwise bill arbitrary jobs.
*Where:* `quota_create` kernel/src/user/syscalls/memory.rs:79; `reserve` kernel/src/object/quota.rs:72.
*Checked by:* `quota_rules`, `charged_vmo_rules`. **tested**

**J9. A charge inside a job's reserve never fails, and no other job can take reserved memory.**
A job may have reserves of kernel bytes and frames (`JobLimits::reserve_kernel_bytes`, `reserve_frames`), each at most its own cap (`Invalid` otherwise). They are claimed at its parent, and passed up as any charge is, when the job is made: `NoMemory` if they do not fit anywhere up the chain, with nothing changed. While the job's claim stays inside its reserve it passes nothing up, so no level above can refuse it; and the parent's claim already counts the whole reserve, so siblings cannot take it. For the kernel heap, what must fit inside the reserve is a charging scope's headroom, charged whole before the call allocates: a page per small object and the whole block for a larger one, even when a page the job holds has room. The reserve stays claimed while the job lives and is given back exactly, at once, when it dies: when it is killed, or when its last holder goes (its last `LiveJob`: every job handle holds one, and so does the kernel code that made it; a process still listed in it; a child job still alive). From then on the parent counts only the dead job's claim: pages and charges it still has (an object a `Weak` or a message in flight keeps, a page its deferred release has not dropped yet) keep their claim until they go, but no longer hold up the reserve. So a job closed or killed can be made again at once. Caps are not reservations and may sum past the machine.
*Why:* `nsd`, `init`, `devd` and the drivers must keep the memory they need whatever the apps beside them do (hardening spec §4), without caps hand-picked to sum below the pools.
*Where:* `raise_claimed`, `held`, `new_child`, `retire`, `let_go`, `kill`, `LiveJob`, `Drop for Job` kernel/src/object/job.rs; `job_create` kernel/src/user/syscalls/job.rs.
*Checked by:* `charge_inside_reserve_never_fails`, `claimed_passes_only_the_excess`, `reserve_refused_when_it_does_not_fit`, `reserve_above_its_cap_is_invalid`, `caps_may_sum_past_the_pool`, `reserve_released_with_the_job`, `reserve_released_at_death_with_pages_left` (a job held only by its child keeps its reserve; the child goes and it comes back while the job's pages are still pinned; a kill gives it back while handles remain), `concurrent_charges_keep_claimed_exact` (no charge inside a reserve refused), `job_rules` (ring 3; checks 41–49: a reserved job holding a child in its pages, killed and closed, is made again at once, which failed before with `NoMemory` at check 45; closed while its child is open it keeps its reserve, and closing the child gives it back, 20 rounds). **tested**

**J10. `job_info` reports the caps in force.**
`job_info` (with `MANAGE`) writes, for each of kernel bytes, frames, processes and threads, the lowest of the job's own cap and every ancestor's, so "no cap beyond the parent's" (`u64::MAX`) resolves up the chain to at most the root's pools; `max_priority` is the ceiling in force; the reserves are the job's own. It writes exactly one 56-byte `JobLimits` image, as `job_usage` does.
*Why:* a supervisor sizing a child's caps (fractions like `frames:75%`) must resolve them against what is really available, never against `u64::MAX`.
*Where:* `caps_in_force` kernel/src/object/job.rs:434; `job_info` kernel/src/user/syscalls/job.rs:130.
*Checked by:* `job_info_reports_cap_in_force`, `job_rules` (ring 3: a fresh job's caps capped by its parent's, `MANAGE` needed, 56 bytes written and the 57th left alone). **tested**

**J11. Every job belongs to an app; only a handle with APP starts a new one.**
`job_create(parent, limits, flags)`: with `JOB_NEW_APP` the job starts a new app, whose id is its own job id (from a counter that only goes up, the root's 1, never reused in a boot), and the parent's handle must hold APP (`AccessDenied`, checked after the handle's type and SPAWN); without the flag it is in its parent's app; other flag bits are `Invalid`. Init's `root_job` has APP. Supervisors start each child as a new app (`init`, `supervisor`); a child's `job` handle carries APP only for a supervisor or with the `app` grant (which needs `job`). `devd` holds no APP and starts its drivers inside its own app (`Ctx::new_apps` false). A child in its supervisor's app gets no `ns` connection (`start_steps` derives it no view), so it holds no connection to `nsd` through which it could use up its supervisor's per-app allowances there and stop the supervisor from starting anything; a driver started with one exits (`holds_no_namespace`).
*Why:* services count allowances per app (N5, N7); counted per job instead, a program holding a job handle would make sub-jobs, each with a fresh allowance.
*Where:* `job_create` kernel/src/user/syscalls/job.rs:41; `Job::new_child`, `Job::new` kernel/src/object/job.rs; `start_steps`, `Ctx::new_apps` user/sumi-rt/src/supervise.rs; `holds_no_namespace` user/sumi-rt/src/driver.rs (called first by `i8042` and `virtio-blk`); `grants` crates/sumi-config/src/lib.rs.
*Checked by:* `apps_follow_the_flag`, `job_rules` (checks 32–38), `no_debug_authority_by_default` (init's `root_job` rights), `app_grant_needs_job`, `selftest` `app_allowance` (no APP in its `job`; two processes of one app share the echo service's 64) and `drivers_in_devd_app`; both boots (a driver given an `ns` connection exits, so `devd` logs `crashed (` and the device checks fail). **tested**

**J12. A suspended job's threads run no user code until its last suspend token closes; a kill still ends them.**
`job_suspend(job)` (needs MANAGE; the root job is `AccessDenied`, a killed job `Invalid`) returns a suspend token, charged to the caller's job (spec §12.7). While any token for a job or an ancestor is open, no thread of a process in that subtree returns to user mode: each job counts the tokens that hold it, its own and every ancestor's, and a thread checks its own job's count at every return to user mode (a system call's entry and exit, an interrupt from ring 3) and before a new thread first enters ring 3, and if it is above 0 blocks there, holding nothing, until it is 0. A thread is never stopped inside a call body; one blocked in a wait stays blocked, and if its wait ends meanwhile it completes the call and stops before returning. Making a token walks the subtree and raises every count; after each job's raise it reads which cores run a thread of that job (each core publishes its running thread's job at every switch; both sides SeqCst), and after the walk it sends each such core but the caller's one reschedule IPI, the IPI a kill sends, so a thread spinning in user mode there enters the kernel and stops at once, and one that switches in later passes a boundary first. No process or thread is walked: at most one IPI per core. A caller that suspends its own job (or an ancestor's) stops too, at the end of that call, as `kill -STOP $$` does: its own token holds it until it is killed or a duplicate held elsewhere closes, and its end closes its token. A child job made while its parent is suspended starts with the parent's count, copied under the parent's lists lock where the walks step the parent; each child is listed with a key from its parent's counter, and a walk visits only the children listed before its step at the parent, so each job gets exactly one step up and one down per token, whatever jobs come and go meanwhile. Closing the token's last handle (a duplicate is the same token), or the end of the process holding it, walks the subtree again, lowers every count and wakes the stopped threads of each job that reaches 0. The stopped wait is killable: a kill wakes the thread, which leaves the stop and ends at once, the token still open. Kernel threads, the deferred-work threads among them, are in no job and never stop; packets keep queueing on a suspended process's ports.
*Why:* job control (Ctrl+Z, `fg`, `bg`) needs a stop that cannot be dodged by a program that never makes a system call, and a stopped job must not outlive its shell ("if the shell dies, its stopped jobs resume", spec §12.7) or survive a kill.
*Where:* `SuspendToken::new`, `SuspendToken::drop`, `Job::suspend_walk`, `Job::new_child` (the copy and the keys) kernel/src/object/job.rs; `stop_if_suspended`, `cores_running`, `interrupt_cores`, `switch_to` (`CoreSched::running_job`), `user_thread_start` kernel/src/sched/mod.rs; `syscall_dispatch` kernel/src/arch/x86_64/syscall.rs; `trap_dispatch` kernel/src/arch/x86_64/trap.rs; `job_suspend` kernel/src/user/syscalls/job.rs.
*Checked by:* `suspend_rules_hold` (ring 3: a counter stops and resumes; two tokens; a duplicate is the same token; AccessDenied without MANAGE, WrongType, BadHandle; a child job made while suspended does not run its new process until the token closes; a killed job is Invalid), `suspend_reaches_other_cores` (a counter spinning in ring 3 on another core stops within 20 ms, and that core's reschedule IPIs rise), `kill_ends_a_suspended_job` (Review Focus 4: SIG_EXITED within 100 ms, the token still open), `holder_death_resumes` (a ring-3 `suspender` killed: its job resumes), `suspended_wait_completes_then_stops` (a thread in `port_wait` takes the packet that arrives but does not return to user mode until the token closes), `suspend_counts_each_job_once`, `suspend_walks_race_new_jobs` (tokens made and closed on one core while jobs are made below on another: no count left behind; visiting every child instead left counts of 1 and below zero), `root_job_suspend_denied`, `self_suspension_stops_the_caller` (a ring-3 program that suspends its own job never returns from the call; a kill ends it and its end closes the token), `suspend_and_kill_hold_bounded` (L7). **tested**

## 6. Cores, scheduling and threads

**S1. No code keeps a reference to "the current core" across a point where the thread may switch.**
A thread can move to another core whenever it is switched out, so per-core data is read with interrupts off around the lookup.
*Why:* the thread would otherwise use another core's run queue, timer queue or TSS.
*Where:* rule at kernel/src/arch/x86_64/percpu.rs:13; `me()` kernel/src/sched/mod.rs:635.
*Checked by:* nothing. **convention**

**S2. Core numbers are dense, 0..n, and a core that fails to start never joins.**
At most 64 cores, so a set of cores fits one `u64`. A late or mismatched core parks before touching shared state.
*Why:* core masks and per-core arrays index by core number.
*Where:* `start_aps`, `ap_main` kernel/src/arch/x86_64/smp.rs:201, :428.
*Checked by:* `core_indices_stay_dense`, `numbering_skips_no_index`. **tested**

**S3. Users can never reach the kernel's level.**
User threads run at 0–31; kernel threads (the reaper among them) at 32. No call or ceiling puts a user thread at 32; only the kernel raises one there, for a kill or while it holds another process's address-space lock.
*Why:* threads at 31 on every core could otherwise starve the reaper, and nothing would be released again.
*Where:* `KERNEL_PRIORITY` kernel/src/sched/runqueue.rs:17; `set_priority` kernel/src/user/syscalls/thread.rs:97.
*Checked by:* `kernel_level_preempts_user_level`, `spinners_at_31_do_not_stop_teardown`. **tested**

**S4. No thread rises above its job's ceiling.**
The effective ceiling is the lowest along the job chain. Setting a priority above it is `AccessDenied`.
*Why:* a program could otherwise starve other jobs.
*Where:* `effective_max_priority` job.rs:488.
*Checked by:* `priority_ceiling_is_the_lowest_of_the_chain`, `thread_rules`. **tested**

**S5. The highest ready level runs; a ready thread waits at most one tick behind a lower level.**
A wake onto a core running something lower tells that core at once (an IPI or a flag checked at the end of the current interrupt or call), and on every tick a busy core steals higher-level work from others.
*Why:* otherwise priorities invert across cores.
*Where:* `place`, `pull`, `tick`, `preempt` sched/mod.rs:463, :552, :866, :991.
*Checked by:* `priority_runs_highest_first`, `priority_wakes_within_a_tick`, `tick_check_steals_from_a_busy_core`. **tested**

**S6. No core runs a thread before its registers are saved.**
A thread's `on_cpu` flag stays set until the next thread on that core has finished switching. While set, the thread can be queued only on that core, and another core switching to it waits for the flag to clear.
*Why:* a thread could otherwise resume on another core from a half-saved stack.
*Where:* `place`, `switch_to`, `finish_switch` sched/mod.rs:463, :1067, :1133; `steal_above` runqueue.rs:120.
*Checked by:* `switch_handoff_stress`. **tested**

**S7. No lock is held across a context switch, and switches happen with interrupts off.**
Interrupt state belongs to the thread (saved with its registers), not to the core.
*Why:* a lock held across a switch deadlocks the next thread.
*Where:* `schedule` sched/mod.rs:1015 (asserts interrupts off); kernel/src/arch/x86_64/context.rs:89.
*Checked by:* the interrupt half is asserted; "no lock held" is not checked. **convention** (half)

**S8. A thread is in at most one run queue; a steal holds one run-queue lock at a time.**
Queue links are part of the thread, so queueing never allocates and a wake from an interrupt cannot fail. Queuing twice panics.
*Why:* double queueing corrupts queues; two run-queue locks could deadlock two stealing cores.
*Where:* `push` runqueue.rs:69; the steal in `pull` sched/mod.rs:552.
*Checked by:* `runqueue_levels_and_steal`, `thread_storm_survives`. **tested**

**S9. FPU/SIMD state and FS/GS base live in the thread, saved on every switch.**
Nothing is cached per core; new threads start from the default state; the kernel itself never uses floating point. A floating-point fault kills only its own process.
*Why:* otherwise state leaks between processes (LazyFP-style) or is lost on migration.
*Where:* `switch_to` sched/mod.rs:1067; `save_user_context` kernel/src/sched/thread.rs:334.
*Checked by:* `fpu_state_is_per_process`, `simd_fault_kills_only_its_process`. **tested**

**S10. A kernel stack is freed only after its thread has left it for good.**
A thread becomes "exited" only once the next thread has switched in; it is reaped after that; its stack is unmapped, shot down on every core, then freed; `SIG_EXITED` is raised last. A thread ending inside a wait unlinks its wait nodes first.
*Why:* otherwise a stack in use is freed, or a wait node dangles.
*Where:* `finish_switch`, `reap`, `end` sched/mod.rs:1133, :834, :1794.
*Checked by:* `exited_threads_are_reaped`, `exit_while_waiting_unlinks`, `kstack_guard_is_unmapped`. **tested**

**S11. A kill takes effect only at a kernel boundary, at level 32, on any core.**
A killed thread is raised to 32, woken if blocked, and IPI'd if running elsewhere. A process's kill marks its live threads a batch of 16 per hold of its list's lock (L7), the batch moved to the back so the threads still to kill stay in front; a thread that exits or faults first kills its siblings that way, with interrupts on, before it ends. The caller is raised to level 32 (`raise_ceiling`) before the hold that begins the ending and stays raised to after its last batch, as each thread it marks is, so from the moment the process is ending no victim at a user level keeps it from its last batch. A thread that exits or faults takes a raise it never drops: it stays at 32 until it has ended. A second kill of a process already ending returns at once, possibly before the first caller's batches are done; those finish at level 32. It ends at system-call entry or exit or on an interrupt from user mode, never in the middle of a call body that still holds references. A killed thread never blocks in a killable wait. The stop of a suspended job (J12) sits beside the kill check, right before it at each of these boundaries and before a new thread first enters user mode: its wait is killable, so a killed thread leaves the stop at once and ends in the check that follows.
*Why:* otherwise a kill is lost, starved, or leaks a call's references.
*Where:* `kill`, `exit_if_killed`, `stop_if_suspended`, `wait_on`, `end`, `raise_ceiling` sched/mod.rs; `Process::begin_ending`, `ProcessThreads::kill_front` user/process.rs; `syscall_dispatch` syscall.rs, `trap_dispatch` trap.rs.
*Checked by:* `kill_reaches_other_core`, `kill_while_waiting`, `kill_while_futex_waiting`, `kill_ends_a_suspended_job`, `suspend_and_kill_hold_bounded` (128 threads, every one killed in batches), `kill_outruns_higher_levels` (a ring-3 killer at level 1 against 16 × cores + 16 threads spinning at level 16, a ktest pause holding the kill asleep right after the hold that began the ending, before it marks any thread, until they spin on every core: every victim ends within 2 s of the kill waking; raised only after that hold, as the first fix had it, or not at all, none ended in 2 s). **tested**

**S12. A thread holding another process's address-space lock runs at level 32.**
It is raised before asking for the lock and drops back only after releasing it; this path is the only way to that lock.
*Why:* a low-level holder preempted everywhere would otherwise block the reaper, which needs that lock.
*Where:* `raise_ceiling` sched/mod.rs:1505; `with_space` process.rs:338.
*Checked by:* `space_lock_holder_does_not_stall_reaper`. **tested**

**S13. Each core has a deferred-work thread at level 32, and interrupts do only constant work.**
The tick looks at its core's timer-queue head and, if that deadline has passed or a log line waits for its readers (`deferred::log_pending`, one load), kicks the core's deferred-work thread (kernel thread `deferred`); a device interrupt masks a level-triggered line, counts, asserts the signal, lists its interrupt object once on its core's pending list and kicks. Waking waiters, posting observations, firing timers, notifying log readers and dropping ports, timers and interrupt objects happen only in that thread (or other threads), with interrupts on, and the thread takes at most `DEFERRED_BATCH` (16) due nodes per hold of a timer-queue lock. The thread works on its core's queue and list by index, so it is correct on whichever core it runs. It is not pinned: an idle core may take it from a busy one, and then core X's timers and interrupt objects are worked at level 32 on core Y, and what it wakes there is placed as by any other waker (`runs_its_own` is false on Y). That is accepted for now: every hold stays bounded (L7) and nothing is reached by the running core's index; the cost is that users on one core who keep arming timers that are almost due can keep another core busy at level 32 (see "Open gaps").
A thread the deferred-work thread wakes on its own core (a deadline passed, a timer fired, an interrupt delivered) is placed as if that core already ran what it will run once the deferred-work thread blocks again (its highest queued level), not the deferred-work thread itself: so it goes back to the core it last ran on, as a wake from the tick did before the thread existed, rather than to whichever core is idle or only looks idle (one spinning with interrupts off, as `panic_halts_other_cores`'s core 2 does for 5 s).
*Why:* an interrupt handler that walks observer lists or tears objects down runs unbounded work with interrupts off, and a last reference dropped there can take locks an interrupt must never take. Counting the deferred-work thread would move almost every timed-out or timer-woken thread off its core, and could park it for seconds on a core that cannot take a reschedule.
A log line only sets a flag (`LOG_PENDING`, and only while a log reader is alive): with interrupts on it also kicks its core's deferred-work thread; with them off (a line may be logged under any `IrqSpinLock`) the next tick on any core kicks, at most one tick later. The thread takes the flag at the start of `work` and walks the at most 16 readers (`notify_readers`), waking and notifying each with no lock held.
*Where:* `deferred::kick`, `deferred::queue_irq`, `deferred::kick_log`, `deferred::log_pending` and the thread's loop (`run`, `work`) kernel/src/sched/deferred.rs; `notify_readers` object/log.rs; `tick`, `check_deadlines` sched/mod.rs; `Irq::fire` irq.rs; `wake_target` sched/mod.rs with `deferred::runs_its_own`.
*Checked by:* `tick_only_kicks`, `timer_posts_with_interrupts_on`, `irq_posts_from_the_deferred_thread`, `stale_fire_after_deferral`, `port_closed_mid_batch`, `deadline_wake_stays_on_its_core` (a thread sleeping 20 times with the other cores idle wakes on the core it slept on at least 10 times: 15 to 20 in 200 runs, 0 before the fix), `reader_readable_after_append` (a line logged with interrupts on and one logged with them off each wake a waiting reader and post its observation, from the deferred-work thread with interrupts on). **tested**

## 7. Locks

**L1. An IrqSpinLock keeps interrupts off while held and while waiting for it, serves cores in the order they asked, and every lock taken from an interrupt is one.**
So an interrupt handler may assume the code it interrupted holds no spin lock on this core. It is a ticket lock: a core takes the next ticket and spins until the lock serves it, so a core that lets go and asks again at once queues behind every core already waiting. A failed `try_lock` takes no ticket (it takes one only if it is served at once), so it leaves nothing for others to wait on. Only the panic path's `steal` skips tickets, those of a holder and of waiters that are halted for good.
*Why:* an interrupt would otherwise spin forever on a lock its own core holds; and with an unfair lock a waiter, interrupts off, can be passed over for as long as another core keeps taking the lock again (L7).
*Where:* `IrqSpinLock::lock`, `try_lock`, `steal` kernel/src/sync.rs.
*Checked by:* `irq_lock_restores_state`, `irq_off_nests_and_restores`, `irq_lock_is_fair` (2000 takes against a core that takes the lock again as soon as it lets go: at most 1 of its holds begins while the taker waits its turn, where a test-and-set lock let 33 to 36 begin), `irq_try_lock_leaves_no_ticket`, `irq_lock_steal_skips_waiters`, `panic_halts_other_cores`. **tested**

**L2. Nothing sleeps with interrupts off.**
The sleeping Mutex is never taken with interrupts off, so never under an IrqSpinLock (the reverse is fine). System calls run with interrupts on.
*Why:* a thread blocking under a spin lock deadlocks every core that wants it.
*Where:* `Mutex::lock` sync.rs (asserts); `assert_interrupts_on` process.rs:555.
*Checked by:* `space_mutex_sleeps`, `syscalls_run_with_interrupts_on`. **tested**

**L3. A thread never holds two address-space locks.**
Reading another process's memory copies one page at a time under that process's lock only.
*Why:* two processes reading each other would deadlock.
*Where:* rule at process.rs:114; partly guarded by the `space()` assert at :321.
*Checked by:* nothing. **convention**

**L4. The Mutex is first-come first-served and loses no hand-off.**
Each lock takes a ticket; unlock serves the next ticket before waking; a killed waiter keeps its place.
*Why:* otherwise waiters starve or a hand-off is lost.
*Where:* `Mutex::lock`, `unlock` sync.rs.
*Checked by:* `mutex_hands_off_in_order`, `mutex_across_cores`. **tested**

**L5. The last reference to a heavy object is never dropped under a spin lock or in interrupt context.**
Processes, channel ends, stream ends, memory objects, threads and suspend tokens are moved out and dropped after unlocking (a suspend token's `Drop` walks its job's subtree, taking each job's lists lock and waking waiter lists). No last reference to anything is dropped in interrupt context: what a fire or a post upgraded is dropped by the deferred-work thread (S13), and an interrupt that finds its object already pending drops its duplicate reference under the irq table's lock, where it is provably not the last. Ports, timers, interrupt objects and suspend tokens assert interrupts are on in their `Drop`, in all builds.
*Why:* teardown frees memory, shoots down TLBs and takes other locks.
*Where:* asserts in `Process::drop` process.rs, `End::drop` channel.rs, `End::drop` stream.rs, `Port::drop` port.rs, `Timer::drop` timer.rs, `Irq::drop` irq.rs, `Notify::drop` wait.rs, `SuspendToken::drop` job.rs; `Irq::fire` irq.rs.
*Checked by:* `no_drop_under_spinlock`, `irq_closed_while_pending`, `port_closed_mid_batch`, `port_last_dropped_by_deferred_thread` (the deferred-work thread drops a port's last reference). **tested**

**L6. Lock order** (outermost first; take only in this direction, never two of the same kind).

1. A process's handle table → an observer list → a port's queue → waiter lists (futex buckets count as waiter lists) → a core's timer queue → a thread's own lock → a core's run queue (and the reaper's queue). A port's queue also nests a taker's thread lock and a run queue, to wake its first taker.
2. A process's list of threads → the thread registry → a thread's own lock → a run queue. The list also nests the process's handle table, only to insert a new thread's handle; no cancel runs under it.
3. A timer object's own lock → one core's timer queue. The timer's lock is never held while a waiter list, an observer list or a port's queue is taken.
4. The irq table → the I/O APIC's lock → the vector pool. A device interrupt also holds the irq table while it lists its object on its core's pending list and kicks the deferred-work thread (that thread's waiter list → a thread's own lock → a run queue). The table is never held while an observer list, a port's queue or any other waiter list is taken.
5. A DMA object's list of pins → a memory object's uses lock. Neither is held while anything else is taken.
6. Leaves (nothing is taken under them, except that a leaf which itself takes nothing, `RING` here, may be taken under another leaf): the kernel heap's lock (`mm::heap`'s `HEAP`; every allocation and free, from under any other lock, never in an interrupt handler: X7), the memory object's uses lock (`Uses`), the PCI configuration lock, the physical-range claims, the I/O port claims, the rejected I/O APIC pages, the per-function DMA table, a core's pending-interrupt list, a job's lists lock, the job accounts lock (`job::ACCOUNTS`), the heap's list of jobs to release (`mm::heap::RELEASES`), the log ring's lock (`log_ring::RING`) and the log readers' registry (`object::log::READERS`). Under the job's lists lock only `Weak` upgrades, list edits (which may allocate, and free: an unlinked entry's free may release its page's charge, taking `ACCOUNTS`, and `RELEASES` for a job's last page) and a suspend count's step or copy (J12; one atomic each) happen; a children walk unlists a dying child's entry it finds (no free: the child's `Drop` frees it, after the lock); a suspend walk reads the cores' published running jobs (one load each, no lock), sends its IPIs after the walk, and wakes a job's `resumed` waiter list only after letting go of it. Under `ACCOUNTS` only one walk of the claims up (or down) the job chain happens, at most 33 levels, allocating and dropping nothing; it is taken from under any other lock (every charge and release, and every free of a job's page, after `HEAP` is let go), a job's lists lock included, and never in interrupt context. Under `RELEASES` only a job is linked or unlinked; it is taken after `HEAP` is let go, from under any lock a free happens under, and the jobs on it are dropped by the deferred-work thread with no lock held, so a job's `Drop` (its parent's lists lock, `ACCOUNTS`) never runs inside a free. Under `RING` only one record's stamps and words are written (or, in the panic's `last_records_unlocked`, nothing: it reads without the lock); it is taken from under any other lock, the other leaves included (a line may be logged holding `HEAP` or `ACCOUNTS`), wherever a line is logged (after the console's lock is let go), which is safe only because nothing is taken under it, and once a panic has begun only tried (B4). Under `READERS` only a slot edit or one `Weak` upgrade happens, one slot per hold; waking and notifying a reader happen after it is let go.
7. An object's own state lock (a channel's core, a stream's state, an exit status, a timer's state) is never held while an observer list, a port's queue or a waiter list is taken. It may be taken under an observer list's lock (a notify reads the signals there) and is let go before a port's lock.
8. The sleeping Mutex comes before any IrqSpinLock, never after: the address-space lock, and a stream's reader and writer turns. A thread holds at most one stream turn, takes no address-space lock under it, and gives it back within the system call after at most 16 rounds of at most 4 KiB: a call moves at most what the ring held (a read) or had room for (a write) when it began, however fast a peer on another core keeps pace and however large `len` is, and nothing under it blocks (a round with no room or no bytes returns). This bound matters because a Mutex wait is not ended by a kill: a killed waiter waits for at most those 16 rounds of each holder ahead of it.

Never: two run queues, two thread locks, two timer queues, two futex buckets; a timer queue under a thread or run-queue lock; a waiter list or timer queue together with a process's list of threads, in either direction; a handle table or the channel owner lock held while waking waiters or notifying observers (a channel write or read returns a `Notify`, which wakes and notifies once its caller has let go of them).

In interrupt context only these are taken: the tick takes its own core's timer queue (to look at the head, released at once) and, to kick, its deferred-work thread's waiter list, a thread's own lock and a run queue; a device interrupt takes the irq table, the I/O APIC's lock and its core's pending-interrupt list, and kicks the same way; the scheduler's own locks. No observer list, port queue, timer object's lock, job's lists lock, job accounts lock or other waiter list is taken there, and nothing is torn down there.
*Why:* two paths taking the same two locks in opposite orders deadlock two cores.
*Where:* stated in object/wait.rs ("Locks", the merged list) and kernel/src/sched/mod.rs ("Locks"). **convention** (no lock-order checker)

**L7. Whatever users hold, interrupts stay off for at most a constant number of steps: in interrupt context, in the deferred-work thread, and under any waiter list's (futex buckets included), observer list's or port's lock in any thread, and under a process's list of threads in a kill or a suspend and a job's lists lock in a walk of its children, whether holding it or waiting for it (at most one hold per other core: the locks are fair); and no system call wakes waiters, or cancels more than one handle's observations, under a handle table's lock. That includes every kernel-heap allocation and free, from any context.**
Counted in loop iterations ("steps"), never in time. The timer tick's deadline check takes at most 8 steps (it looks at the root of its core's timer heap and kicks); a device interrupt's handler at most 8 (it masks, counts, asserts, lists its object once and kicks). The rest of the tick, `preempt`, grows only with the number of cores: `pull` scans the cores, `steal_above` skips at most the threads still switching out (each is placed on its own core, so a victim's queue holds about one), and the run-queue operations are bit scans of a level mask. No hold of any of these locks, by any thread (the deferred-work thread's included), takes more than 1088 steps: one walk of a full observer list (at most 1024, W2) plus a timer-heap operation's worth (a batch of at most 16 nodes from a timer heap of O(log n) depth). The same holds for a handle table's lock in the calls named below, except while the table grows: then it also copies its slots, a stretch bounded by `HANDLE_TABLE_MAX` (4096) but not by 1088 (see "Open gaps").
- **Waiter lists.** A wake takes waiters off a list at most 16 per hold of its lock, letting go of it between batches (W1); linking and unlinking are constant work. A post does not wake the port's waiters under the observer list's lock: `notify` wakes them once it has let go.
- **Futex buckets.** A wake walks its bucket at most 16 nodes per hold, holding its place with a node of its own between batches, and wakes only waiters linked before it began (W4). A wait's check and link, and a leave, are constant work.
- **Ports.** Every hold of a port's lock is constant work: a post, a take, a withdrawal, a user packet queued, a taker joining or leaving the line, waking the first taker. A handle to a port leaving a table wakes its takers through a waiter list of their own, in batches, never by walking the line under the port's lock; so a deferred-work thread posting to a port waits on its lock for at most one such hold per other core (see "Waiting for a lock").
- **Waiting for a lock.** Every lock above is an `IrqSpinLock`, which serves cores in the order they asked (L1). A core waiting for one spins with interrupts off for at most the holds of the cores ahead of it, one per other core (a core waits for one lock at a time, and never for one it holds), each within the bound above. So a wake that takes a list's or a bucket's lock again at once after a gap, or threads using a port in a loop, cannot keep another core waiting for longer: with a test-and-set lock they could, for as long as the walk or the loop lasts.
- **Kernel heap.** Every allocation and free takes at most `HEAP_STEP_BUDGET` (32) steps, however users fragment the heap: requests up to 2048 bytes are objects of eight size classes (16 to 2048 bytes) carved from 4 KiB slab pages, each page with its own free list and a bump index, the pages with a free object on a doubly linked list per class; larger requests and slab pages come from a buddy allocator over the 64 MiB region, orders 0 to 14, with a doubly linked free list, a bitmap per order and a mask of non-empty orders. Every slab page and block has an owner, the kernel or one job, and each owner has its own partial lists per class (a job's in the job), so an object goes back to its own page in O(1); a page joining or leaving a job is a counter and a reference, no step. But a free that empties a job's page also releases that page's charge, after the heap's lock and inside whatever hold its caller has: one walk of the usages and one of the claims under `ACCOUNTS` (at most `JOB_DEPTH_MAX` + 1, that is 33 levels each, not counted by `budget::step`), and for the job's last page a link onto the heap's list of jobs to release (`RELEASES`, constant). Constant, but on top of the 32. So nothing is searched: an allocation splits at most 14 times and a free merges at most 14 times, each a list operation, at most 31 steps in all. Its lock is an `IrqSpinLock` (fair, L1) and a leaf (L6). Its steps count inside whatever lock hold allocates. Once a panic has begun the lock is only tried (B4).
- **Streams.** A stream read or write holds the stream's state lock (an `IrqSpinLock`) only to copy one round of at most 4 KiB (`BOUNCE_BYTES`) between a ring and a kernel buffer on the caller's stack, or to move the ring's indices; the copy from or to user memory runs with that lock let go and interrupts on, under the end's reader or writer turn (a sleeping Mutex), and so do the wake and notify that follow (once the ring turns non-empty, or a full ring gets room). A call takes at most 16 rounds (`ROUNDS_MAX`), whatever `len` asks: it moves at most what the ring held or had room for when it began, at most 65 536 bytes (the ring's limit, past which a write is `ShouldWait`), every round full but the last, however fast a peer on another core keeps pace (`stream_call_bounded_by_one_ring`: a write and a read of three rings' worth, with a peer on another core draining or refilling meanwhile, each move at most one ring's worth in at most 16 rounds; on the first version a write moved all 196 608 bytes in 48 rounds). The round's copy under the state lock is a memcpy of at most 4 KiB, not counted by `budget::step`: constant by reading only.
- **Processes and jobs.** A process's kill (`process_kill`, `job_kill`, and an `exit` or a fault, which kill the other threads before the ending thread turns interrupts off) kills its live threads at most 16 (`KILL_BATCH`) per hold of its list's lock, interrupts on between holds, each batch moved to the back of the list so the threads still to kill stay in front, the caller raised to level 32 from before the hold that begins the ending to after its last batch (S11). A suspend token walks no process or thread: per job it raises, one step under the job's lists lock, then one load per core with no lock held (`cores_running`), and after the walk at most one reschedule IPI per other core (`interrupt_cores`), O(cores). A walk of a job's children (a kill's, a suspend token's, `for_each_pid`'s) looks at no more than 8 entries (`BATCH`) per hold of the job's lists lock: each batch starts right after the last child the walk holds (a child finds its entry in constant time; a held child stays listed), and a dying child a batch finds is unlisted there, so no later batch passes it.
- **Handle tables.** A channel write or read wakes the peer's waiters (and notifies its observations) after the caller's table lock is released (`Notify`). A message or a spawn takes its handles out under the sender's table lock and cancels their observations after releasing it, handle by handle; a process's teardown empties its table under the lock and cancels the same way; a close cancels its one handle under the lock, one walk of one observer list.
Everything users can make large is capped: observations per object (W2), user packets per port (W7), timers per process (W8), bytes per stream ring (C6; filled by `stream_moves_bytes_in_order` and `stream_rules_hold`, past it `ShouldWait`). Not covered: a handle table's growth, `OWNER_LOCK`, the futex wake's whole walk, `preempt` (shown by reading only) and every other spinning lock; they are listed once, under "Open gaps" ("L7 beyond these locks").
*Why:* an interrupt or a lock hold that grows with what a user holds lets one program stall a core, and every thread on it, for as long as it likes.
*Where:* `IrqSpinLock::lock` sync.rs; `check_deadlines` sched/mod.rs; `Irq::fire` irq.rs; `TimerQueue::take_due` sched/timer.rs; `ObserverList::notify` (the port wakes past the lock), `WaiterList::wake_all`, `Notify::fire` and `handle_left` wait.rs; `wake` futex.rs; `Port::wake_all` port.rs; `write_from` user/syscalls/channel.rs; `End::write_with`, `End::read_with` (the bounce rounds) kernel/src/object/stream.rs; `move_out` user/syscalls/process.rs; `Process::release` process.rs; `preempt`, `pull`, `steal_above` sched/mod.rs and runqueue.rs; `Heap::alloc`, `Heap::dealloc` (the global allocator, `KernelHeap`) kernel/src/mm/heap.rs; `Process::begin_ending`, `ProcessThreads::kill_front` kernel/src/user/process.rs and `end` sched/mod.rs; `Job::suspend_walk`, `Job::for_each_child`, `Job::next_children` kernel/src/object/job.rs and `cores_running`, `interrupt_cores` sched/mod.rs. The step counters, `measure` and the per-hold count of a deferred-work thread (or of one thread a test names) are in `sched::budget` (ktest builds), with the budgets `TICK_STEP_BUDGET`, `IRQ_STEP_BUDGET`, `DEFERRED_HOLD_BUDGET` and `HEAP_STEP_BUDGET`.
*Checked by:* `interrupts_off_budget` (every limit full at once: 1024 timers due at one instant on one core, the first observed 1024 times on one port, with 1152 threads in `wait_one` on that timer and 1152 on that port, each enough to break the budget on its own if woken in one hold; an interrupt object observed 1024 times on a port holding 4096 user packets; real ticks and a real self-IPI measured, then the drain, in which every waiter wakes), `teardown_cancels_handle_by_handle` (a process whose 16 handles to one timer hold its full 1024 observations: its teardown holds no lock for more than one walk), `futex_wake_holds_bounded` (256 waiters in one bucket: at most 16 steps per hold, where a walk in one hold took 256), `port_close_wakes_in_batches` (closing a handle with 256 takers: at most 16, was 256), `channel_wakes_outside_the_table_lock` (a write and a read with 256 waiters on the end they wake: at most 16 each, was 256), `moving_handles_cancels_outside_the_table_lock` (a message moving 16 handles and a spawn moving 64, carrying full observer lists: one walk, 1024, where cancelling under the table's lock took 8704 and 34816), `heap_insert_is_logarithmic`, `irq_lock_is_fair` (a waiter is passed over by at most 1 hold of a core that takes the lock again at once; 33 to 36 with the old test-and-set lock), `heap_steps_bounded_when_fragmented` (Review Focus 5: 20 000 blocks of mixed sizes, every other one freed in a scattered order, then 1000 allocations and frees of mixed sizes: none takes more than 32 steps, and every one counts at least 1; the old first-fit allocator, its walks counted the same way, took up to 453), `heap_worst_case_steps_add_up` (the whole worst case on a heap of its own whose region is one order-14 block: a 16-byte object, for the kernel and for a job, counts 31 steps to allocate and 31 to free), `suspend_and_kill_hold_bounded` (a process of 128 threads parked in `futex_wait`: 20 suspend walks up and down hold a lock for exactly 1 step and its kill for at most 16, `KILL_BATCH`, where walking the threads under the list's lock took 128 each; 20 tokens, measured apart, at most a heap operation's 32), `job_walks_hold_bounded` (a job of 256 children: four suspend walks up and down, a full walk and a kill hold its lists lock for at most 8 steps, `BATCH`, where finding each batch by scanning from the head took 256; tokens, measured apart, at most 32). **tested** (`preempt`, and a stream round's copy of at most 4 KiB under the stream's state lock, by reading only: neither is measured)

## 8. Waiting

**W1. Link, then check, then block: no lost wakeups.**
A waiter records its wait (under its thread's lock), then links itself into the object's waiter list, then checks the signals, and blocks only if nothing it wants is set and no wake arrived since it recorded the wait. Whoever changes state does so first and wakes afterwards. A woken waiter always checks again. Waiting allocates nothing.
A wake takes off the list only the waiters linked before it began, at most 16 per hold of the list's lock, letting go of it between batches: a waiter that links meanwhile links after the change, so its check sees it. A node a wake takes off leaves its trace only in its thread's wait record (woken if blocked, else `pending`, so it does not block), which is why the record comes before the link: a wake between a link and a later record would take the node off and note nothing, and the waiter could block with no node on the list (the lost wakeup that hung `mutex_across_cores` after the batched wake landed).
*Why:* a thread could otherwise sleep forever although its event happened.
*Where:* `wait_on` sched/mod.rs; `WaitNodes::link` (hands over the record before linking), `WaiterList::wake_all`, `unlink` wait.rs.
*Checked by:* `wait_rules`, `woken_waiter_rechecks`, `wake_between_link_and_record` (a wake forced in just after the link, by a ktest hook: the waiter is still woken by its change, not its deadline), `mutex_across_cores`, `interrupts_off_budget` (1408 waiters on two objects, each woken in batches: all wake). **tested**

**W2. An observation posts at most one packet, never a stale one, and is freed exactly once.**
`wait_async` links the observation, then checks, and posts at once if the signal is already set. The packet is part of the observation, so posting never allocates or fails. A notify re-reads the signals under the list's lock, so a signal already withdrawn is not posted. It posts at most 16 observations per hold of the list's lock and starts again from the head after each batch, with no cutoff at the observations there when it began (unlike `wake_all`, W1, and the futex wake, W4): each hold is bounded (L7), but an observation consumed and re-armed on another core meanwhile can be posted again by the same notify, so threads that keep doing so can stretch one notify, and the deferred-work thread running it, at level 32 (see "Open gaps"). At most 64 live observations per handle, and at most 1024 per object through all its handles (`wait_async` past either: `NoMemory`); observations whose port is gone do not count, and `wait_async` frees them as it counts. So no object's observer list ever holds more than 1024. Exactly one party frees each observation, decided under a lock.
*Why:* otherwise signals are lost, a job's usage grows without bound, or memory is freed twice.
A notify runs only in thread context with interrupts on (asserted); timer fires and interrupts are posted by the deferred-work thread (S13).
*Where:* `observe`, `notify`, `cancel` wait.rs (the per-object count is `ObserverList`'s `live`, kept under the list's lock); `post` port.rs.
*Checked by:* `many_observers_one_port`, `dead_port_frees_observations`, `late_write_notify_posts_current_signals`, `timer_posts_with_interrupts_on`, `observers_per_object_capped`, `port_rules` (17 handles to one timer). **tested**

**W3. Each port packet goes to exactly one taker, oldest taker first; a faulting copy loses nothing.**
Threads in `port_wait` form a line; only the first may take a packet, and one leaving for any reason wakes the next if a packet remains. Packets come out oldest first. A packet is copied out before it leaves the queue; if the copy faults it stays at the head. User packets are charged to the queuing job until read.
*Why:* otherwise packets are lost, a waiter starves, or a bad pointer destroys a packet.
*Where:* `wake_first_taker`, `take`, `wait_checking` kernel/src/object/port.rs:256, :415, :518.
*Checked by:* `port_wait_oldest_first`, `port_wait_many_threads`, `user_packet_charged`. **tested**

**W4. A futex's check and enqueue are one step against wake.**
`futex_wait` reads the word and links under the bucket lock; `futex_wake` unlinks oldest first under the same lock. Buckets are keyed by pid, never by pointer.
A wake walks its bucket at most 16 nodes per hold of the lock, and lets go of it between batches, leaving a place-holder node of its own (on its stack, matching nothing) where it stopped; it wakes only waiters linked before it began (each node records the bucket's count of links). A waiter that links later read the word under the lock after the wake first took it, so after the waker's change: it needs no wake, and cannot keep a wake going.
*Why:* a wake between check and sleep would otherwise be lost; and a bucket holds every waiter hashed there, of any process, so a walk of it in one hold would let one program keep interrupts off for as long as it likes (L7).
*Where:* `wait`, `wake` (with `FutexBucket::insert_before` for the place-holder) kernel/src/object/futex.rs.
*Checked by:* `futex_no_lost_wakeup`, `futex_mutex_counter_exact`, `futex_rules_hold` (oldest first), `futex_wake_holds_bounded` (256 waiters of one process on 16 addresses in one bucket: a wake by another process matching none, and wakes of theirs, each hold the bucket for at most 16 steps; every waiter wakes once), `futex_place_holder_gap` (two wakes held in their gaps by a ktest hook, place-holders side by side; the waiters just before and just after them killed; then both go on at once on two cores, crossing each other's place-holders: every waiter is woken once or has left, no place-holder stays linked; resuming at the node saved before the gap instead of after the place-holder faults on the killed waiter's freed stack). **tested**

**W5. A sleeping thread's deadline survives migration.**
The deadline node is queued at most once, in the core it slept on, and leaves that queue before the wait returns, removed from whichever core the thread now runs on.
*Why:* a node left behind on a freed stack would corrupt the queue.
*Where:* `TimerQueue::insert`, `TimerQueue::remove_node` and the free function `remove` kernel/src/sched/timer.rs.
*Checked by:* `stolen_thread_keeps_deadline`, `early_wake_unlinks_timer`, `heap_random_ops_match_a_model`. **tested**

**W6. A stale timer fire is harmless.**
Every set or cancel bumps the timer's generation; a fire acts, and a notify posts, only if the generation still matches. This holds across the deferral too: a timer set again or cancelled after the deferred-work thread took its node, but before it delivered the fire, posts nothing for the old deadline. The timer queue never keeps a closed timer alive.
*Why:* a re-arm racing a fire on another core would otherwise signal the old deadline.
*Where:* `set`, `fire` kernel/src/object/timer.rs.
*Checked by:* `stale_fire_posts_nothing`, `stale_fire_after_deferral`, `rearm_across_cores`, `closed_armed_timer_unlinks`. **tested**

**W7. A port holds at most 4096 user packets.**
`port_queue` on a port that holds 4096 user packets returns `ShouldWait`; reading one makes room for one. Signal packets are not counted: each is part of an observation, which W2 limits already.
*Why:* a port's user packets are charged to the queuer's job, but without a cap one program could queue until its job runs dry, and a reader would face an unbounded backlog.
*Where:* `Port::queue_user` port.rs (the count is the user list's length, checked under the port's lock).
*Checked by:* `port_rules` (4096 succeed, the next is `ShouldWait`, one read makes room), `interrupts_off_budget`. **tested**

**W8. A process has at most 1024 timer objects alive.**
`timer_create` past 1024 returns `NoMemory`. Each process has a timer count; a timer takes one from its creator's count when it is made and gives it back only when it dies, so a timer moved into a message or another process still counts for its creator. The count is an atomic, exact across cores.
*Why:* timers sit in the per-core timer queues; without a cap one program could fill a core's queue without bound.
*Where:* `Timer::new`, `TimerCount` timer.rs; `Process::timers` process.rs; `timer_create` syscalls/port.rs.
*Checked by:* `timer_rules` (1024 succeed, the next is `NoMemory`, closing one makes room, a timer passed to a child at spawn still counts until the child is killed), `interrupts_off_budget`. **tested**

## 9. Hardware

**X1. Hardware objects only through the hardware authority.**
Interrupt, I/O-port, MMIO and DMA objects and PCI configuration access all require a handle to the one hardware authority with HARDWARE. It is made once at boot and cannot be constructed elsewhere. Only init receives it. Init passes it on only through a config `grants` line, which only `init`'s direct children may have; the shipped configs give it to `devd` alone, and `devd` gives drivers objects, never the authority.
*Why:* otherwise any process could program devices, and through DMA reach all memory.
*Where:* `authority_of` kernel/src/user/syscalls/hw.rs:23; private constructor authority.rs:41; `init_bootstrap` kernel/src/user/mod.rs:252; `Config::check` crates/sumi-config/src/lib.rs:752; the drivers' context without it user/devd/src/main.rs:597.
*Checked by:* `irq_rules`, `hw_rules` (kernel); `authority_grants_only_below_init`, `shipped_configs_load` (pins `devd`'s grants; that no other shipped node is granted it is not checked). **tested**

**X2. Each piece of hardware has at most one holder.**
At most one live object per interrupt line, I/O port, MMIO page, and PCI function's DMA; a second claim is `Busy` until the first object is destroyed. Interrupt and MMIO handles carry no DUPLICATE.
*Why:* two drivers would otherwise fight over one device.
*Where:* `Irq::create` kernel/src/object/irq.rs:207; `IoPorts::new` kernel/src/object/ioport.rs:63; `create_physical` memory.rs:139; `Dma::create` kernel/src/object/dma.rs:93.
*Checked by:* `irq_rules` (ISA 1 twice), `hw_rules`, `ioport_claims_by_word`. **tested**

**X3. Kernel-owned hardware is refused to everyone.**
ISA lines 0, 2, 4; the PIC, PIT, COM1, PCI-configuration and QEMU debug-exit ports; RAM, the local APIC page and every I/O APIC page. Range checks use 64-bit arithmetic so nothing wraps past them.
*Why:* a driver could otherwise reprogram the timer, end the VM, or map kernel memory.
*Where:* `new_isa` irq.rs:183; ioport.rs:27; `kernel_owns` memory.rs:458; `check` ioport.rs:95.
The framebuffer's pages stay refused to `mmio_create` (they are RAM to the kernel's memory map); they reach user space only through a claim of the screen (`framebuffer_claim`, B12), which makes an object of its own kind (X4).
*Checked by:* `irq_rules`, `ioport_ranges`, `physical_ranges_checked`, `rejected_ioapic_page_refused`. Gap: ISA refusal is by line number, not GSI. **tested**

**X4. Device memory is uncached, never executable, never pinned, never copied by the kernel.**
A physical memory object (`mmio_create`) owns no frames and is mapped uncached (`NO_CACHE | WRITE_THROUGH`). The framebuffer object a claim of the screen makes (B12) is a third kind that likewise owns no frames, is never executable or pinned and never copied by the kernel (`vmo_read`/`vmo_write` `Invalid`; `process_read_memory` refuses every page not mapped write-back), but is mapped with the memory type of the kernel's own mapping of the same pages (write-combining under Limine: PAT entry 5), read from that mapping's page-table entry when the framebuffer object is made, so no page is mapped with two memory types. The PAT bit of a 4 KiB entry is the bit the page-table crate takes for a huge page, so such a page is mapped by writing its whole entry at once (never present with another type) and unmapped by clearing it.
*Why:* cached or executable device memory is wrong or dangerous; one page mapped with two memory types is undefined behaviour on x86 (the caches can disagree).
*Where:* `mapped`, `pin`, `check_range`, `cache_type` memory.rs; `map_object`, `map_page_with_pat`, `unmap_page`, `CacheType`, `kernel_cache_type` vmm.rs; `read_translated` usercopy.rs; `make` kernel/src/object/framebuffer.rs.
*Checked by:* `mmio_mapping_uncached`, `hw_rules`, `framebuffer_takeback_waits_for_last_mapping` (each page's type equals the kernel mapping's, page by page; not executable, read or pinned), `fb_rules` (`vmo_read` `Invalid`, `MAP_EXEC` `AccessDenied`). **tested**

**X5. Interrupt lines are masked unless owned; a level-triggered line stays masked until acknowledged.**
Every I/O APIC entry starts masked and is unmasked only when an interrupt object routes it. A level-triggered line is masked as it fires and unmasked by `irq_ack`. Destroying the object masks it again.
*Why:* an unowned line could storm; a level line would re-fire forever before the user-space driver runs.
*Where:* kernel/src/arch/x86_64/ioapic.rs:125; `fire`, `ack`, `Drop` irq.rs:286, :326, :355.
*Checked by:* `level_line_masked_until_ack`, `irq_rules`. **tested**

**X6. No interrupt is lost and none is reported twice.**
`fire` counts, then sets the signal; `ack` clears the signal, then takes the count. An interrupt between `ack` and the driver re-arming leaves the signal set, so re-arming posts at once. `fire` sets the signal before it marks the object pending, and `deliver` (the deferred-work thread) clears the mark before it wakes and notifies, so an interrupt that found its object already listed is seen by that delivery. A late notify re-checks the signal, so an acknowledged interrupt posts nothing.
*Why:* a driver would otherwise wait forever, or service a phantom interrupt.
*Where:* `fire`, `deliver`, `ack` irq.rs.
*Checked by:* `irq_between_ack_and_rearm` (an `irq_rules` check), `irq_stale_fire_posts_nothing`, `irq_posts_from_the_deferred_thread`. **tested**

**X7. Every device vector gets its EOI, and a freed vector is not reused soon.**
EOI is sent even for a vector with no owner. Vectors are handed out round-robin. The vector table holds owners weakly, so a late interrupt never reaches a new owner or keeps an object alive. The interrupt path never allocates or blocks: the pending-interrupt list it lists an object on is a fixed array of one slot per device vector.
*Why:* a missing EOI blocks the timer on that core; a reused vector misdelivers.
*Where:* `device_interrupt` irq.rs; `queue_irq` kernel/src/sched/deferred.rs; kernel/src/arch/x86_64/vectors.rs.
*Checked by:* `unknown_vector_eoi`, `msi_irq_self_ipi`, `irq_closed_while_pending`; `irq_posts_from_the_deferred_thread` for the listing (an object is listed once). "Never allocates" is not asserted. **tested**

**X8. PCI configuration access is atomic and kernel-only.**
Only the kernel touches ports 0xCF8–0xCFF, and each access, including read-modify-write, happens under one lock.
*Why:* interleaved accesses would hit the wrong device's register.
*Where:* `config_read`, `config_write`, `config_update` kernel/src/arch/x86_64/pci.rs:50–92.
*Checked by:* argument checks only; atomicity has no concurrency test. **untested** (atomicity)

**X9. DMA stops before its memory is released.**
When a DMA object dies, the kernel first clears Bus Master Enable on that PCI function and reads it back, then releases the pinned memory, and only then is the function free for a new DMA object. A pinned memory object stays alive until unpinned or the DMA object dies. A `dma_pin` or MSI `irq_create` whose output write faults undoes itself.
*Why:* a crashed driver's device could otherwise write into freed, reused memory.
*Where:* `Dma::drop` dma.rs:164; `dma_pin_in` hw.rs:241.
*Checked by:* `dma_quarantine_order`, `dma_survives_one_handle`, `dma_pin_addresses_match`. **tested**

## 10. Boot and panic

**B1. The kernel parses only two formats and resolves no paths.**
ACPI's MADT (to route interrupts) and FADT (for its reset register, B13), and the ramdisk's tar archive (to find `bin/init` by its exact name), all through host-tested crates that return errors, never panic, on bad input. The kept panic report (B13) is checked by magic, length and CRC-32 before a byte of it is used. Path resolution is `nsd`'s, in user space.
*Why:* kernel attack surface; a bad table must not crash the kernel.
*Where:* crates/sumi-acpi (`find_madt`, `find_fadt`, `Fadt::reset`); crates/sumi-initrd (`Archive::find` lib.rs:193); `decode` crates/sumi-panic.
*Checked by:* `random_mutations_never_panic` (both crates), `random_bytes_never_panic`, `every_truncation_is_an_error` (sumi-acpi), `every_truncation_is_bounded_and_a_prefix` (sumi-initrd), `madt_found`, `initrd_module_present`; `fadt_reset_register_found`, `fadt_without_reset_flag_has_none`, `every_fadt_truncation_is_an_error`, `random_fadt_mutations_never_panic` (sumi-acpi); `kept_record_rejects_bad_checksum`, `kept_record_rejects_every_truncated_length`, `random_kept_pages_never_panic` (10 000 seeded inputs; sumi-panic). **tested**

**B2. The ramdisk is read-only to everyone.**
The kernel copies it into a memory object charged to the root job and gives init a handle without WRITE (`READ | MAP | DUPLICATE | TRANSFER`). It starts `bin/init` from it; a missing ramdisk or `bin/init` is a boot panic. `init` hands out only copies (`GetVmo`, never writable).
*Why:* init must not be able to change the programs everyone else is started from.
*Where:* `initrd`, `INITRD_RIGHTS` kernel/src/user/mod.rs:238, :226; `kmain_thread` kernel/src/main.rs:79.
*Checked by:* `initrd_module_present` (the copy holds the module; the programs are there), `no_debug_authority_by_default` (init's `initrd` rights lack WRITE). The two boot panics are not tested. **tested**

**B3. Init starts with exactly its bootstrap set.**
`debug_log`, `root_job` (with `APP_JOB_RIGHTS`: init starts apps), `identity_authority`, `hardware_authority`, `initrd`, `log_source` (with `LOG_SOURCE_RIGHTS`: READ, DUPLICATE, TRANSFER; B11), `framebuffer` (with `FRAMEBUFFER_RIGHTS`: WRITE, DUPLICATE, TRANSFER; only when the kernel kept a framebuffer; B12); `debug_authority` only with SIP off.
*Why:* any extra handle is ambient authority.
*Where:* `init_bootstrap` kernel/src/user/mod.rs:252.
*Checked by:* `no_debug_authority_by_default` (the exact names and rights, `log_source`'s and `framebuffer`'s included), `debug_authority_reads_any` (the SIP-off boot). **tested**

**B4. A panic stops every other core before it prints, and only the first panic reports.**
Interrupts off; other cores stopped with an NMI (which reaches a core spinning with interrupts off), and the panic waits up to 1 s for each to confirm it halted; then it prints on serial, then on the screen. A second panicking core halts silently; a nested panic (the report itself faulted) prints one line and restarts at once (`reset::restart`; in a ktest build it exits QEMU). The panic path waits on no lock: it takes the log lock only by trying, or by force once every other core is halted (B6). It allocates nothing; should anything allocate once a panic has begun, the kernel heap's lock is only tried (a halted core may hold it or a ticket for it), and a refused allocation is null, a refused free leaks its block (`panic::in_progress`, `lock_heap` mm/heap.rs; `heap_in_a_panic_is_only_tried`). Likewise the log ring's lock (`RING`) is only tried once a panic has begun, and a line it cannot take is not kept in the ring (`lock_ring` log_ring.rs); the panic page reads the ring with no lock at all (`last_records_unlocked`, B10). The panic page and the kept record (B13) are built without allocating or locking: the report's text, its location and the last 20 records are copied into static buffers only the first panicking core touches (`PanicOnly`), the page is laid out by `sumi-panic` (`no_std`, no allocation) into those buffers, serial and fresh consoles over the kept framebuffer, and the kept page is written through the HHDM; the wait polls the keyboard controller and the TSC with interrupts off, every timed wait also bounded by a count of turns so it ends even before the clock runs (`time::SpinDeadline`), and the restart (`reset::restart`) uses the reset register found and mapped at boot.
*Why:* otherwise the report is garbled or threads keep running on a broken kernel.
*Where:* `panic` kernel/src/panic.rs:26; `stop_other_cores` smp.rs:710 (`HALT_TIMEOUT_NS` :84); `show`, `wait_and_restart` kernel/src/panic_page.rs; `page`, `encode` crates/sumi-panic.
*Checked by:* `panic_halts_other_cores`, `panic_disables_interrupts`; every should_panic boot fails unless every other core confirmed it stopped (`ktest::on_panic` kernel/src/ktest.rs:215). Second-core and nested paths **untested**. **tested**

**B5. NMI and machine-check entry find the right per-core data even mid-`swapgs`.**
Their entry checks the GS base itself instead of trusting the mode it came from.
*Why:* the panic halt would otherwise read user memory as kernel data.
*Where:* `sumi_trap_paranoid` kernel/src/arch/x86_64/trap.rs:158.
*Checked by:* `nmi_in_swapgs_window_finds_percpu`. **tested**

**B6. A panic always reaches the screen, even when the log lock is held.**
Once every other core has confirmed it halted, the panic takes the log lock even if it is held: its holder is this core, in a panic that never returns to it, or a halted core, so nobody would ever release it; a core halted while waiting its turn for it leaves a ticket nobody will take, and the panic skips that too. If any core did not confirm, a held lock is left alone and only serial has the report. Serial output does not depend on the log lock.
*Why:* a panic that came while logging (on this core, or on one halted mid-line) would otherwise draw nothing, and the user would see a frozen screen with no reason.
*Where:* `panic_print` kernel/src/klog.rs (draws the page, `panic_page::Screen::draw`); `IrqSpinLock::steal` kernel/src/sync.rs (serves a ticket of its own, skipping the holder's and any halted waiter's); `panic` panic.rs:26 (passes `running == 0`).
*Checked by:* should_panic boots `panic_with_log_lock_held` (this core holds it) and `panic_with_log_lock_held_elsewhere` (a core halted while holding it); the `sumi.test_ap_panic=hold` boot (a starting core holds it and cannot confirm: the panic must draw nothing, `panic: 0 of 0 characters on screen`; `check_ap_panic_boot` xtask/src/main.rs:792). Every should_panic boot fails unless its message was drawn whole (`ktest::on_panic`). `irq_lock_steal_skips_waiters` (a lock held by a forgotten guard, with a waiter's ticket nobody will take: `steal` takes it at once, and the lock is free after). **tested**

**B7. A starting core counts as running until it registers, and a core that registers too late halts itself.**
An AP that runs kernel code before it registers (it may log) cannot be reached by the panic's NMIs, so it sets a flag first and the panic counts it as running until it parks or is about to register. An AP that sees the panic before that parks at once. An AP that registers after the panic chose which cores to stop checks for the panic right after registering and halts itself. The fences on both sides make one of the two sides see the other.
*Why:* otherwise B6 could take the log lock from a core that is still running, or a late core could run threads on a panicked kernel.
*Where:* `ap_main` kernel/src/arch/x86_64/smp.rs:428 (`AP_UNREGISTERED`, the check after `percpu::register`); `stop_other_cores`, `unregistered_aps` smp.rs:710, :738; `halt_here` :679.
*Checked by:* the boots `sumi.test_ap_panic=hold` (`panic: cores 1 did not stop`) and `sumi.test_ap_panic=late` (`smp: the late core halted itself`, no core left running), both through `check_ap_panic_boot` xtask/src/main.rs:792. **tested**

**B8. The kernel keeps its own framebuffer mapping for life.**
The framebuffer's description (address of the kernel's mapping, its physical address, size, stride, pixel format) is kept apart from the console, set once at boot and never cleared, and the kernel never unmaps it. A framebuffer that breaks the surface contract (`Framebuffer::validate`: `width ≤ stride`, each channel shift 0, 8, 16 or 24 and the three distinct, wider and taller than the boot log's padding on both sides) is treated as none (serial only). A panic always draws its page (B13) on fresh consoles over this mapping, whether or not a display manager holds the screen (B12), and takes the screen back for good. The handover keeps the mapping: `hand_over_screen` only drops the console and never unmaps, and `take_screen_back` builds its console over the same mapping.
*Why:* once a display manager owns the screen, a panic would otherwise draw nothing at all.
*Where:* `KEPT_FRAMEBUFFER`, `KeptFramebuffer::console`, `usable`, `hand_over_screen`, `take_screen_back` kernel/src/klog.rs; set in `init`; used by `panic_print`; `Framebuffer::validate` kernel/src/boot.rs.
*Checked by:* should_panic boot `panic_after_console_handover` (the screen handed over through `hand_over_screen`, the panic still drawn whole); `invalid_framebuffer_is_none` (`width > stride`, two equal shifts, a shift of 3 or 32, no room inside the padding: each refused). **tested**

**B12. The framebuffer has at most one claim, and the kernel takes the screen back when the claimed object dies.**
When the kernel kept a framebuffer (B8) there is one framebuffer object; init gets it in its bootstrap (`framebuffer`, B3) and passes it only to direct children whose config grants `framebuffer` (the display manager; the config refuses the grant anywhere else). `framebuffer_claim` needs WRITE on it (`AccessDenied` without; `WrongType` for another handle; `Fault` for an `out` that is not writable user memory, checked before the claim). It makes a memory object over the framebuffer's pages (X4), charged to the claimant's job as kernel bytes, with `FRAMEBUFFER_MEMORY_RIGHTS` (READ, WRITE, MAP: never EXECUTE, and no DUPLICATE or TRANSFER, so the claim stays with its process), and hands the screen over: the kernel draws no log line on it from then on, though every line still goes to serial and the log ring. A second claim is `Busy` while that object lives. The claim ends only when the object dies, that is when its last handle is closed and its last mapping is gone (M5): a mapping still live in another thread of a dying display manager keeps the screen claimed, so the kernel never draws over pixels someone else still writes. Then the kernel takes the screen back (a fresh console over its own mapping, the screen cleared, and the warning `fb  display manager ended; the kernel draws the log again`), and only after that is the claim free, so a new claim can never be overdrawn by a late take-back. An `out` that stops being writable after the claim undoes it (the object is dropped, the screen taken back). The claim is a value (`Claim`) that the winning claim moves into the object, so it ends exactly once on every path: with the object, or, if the object was never made (no room) or its charging scope dropped it (an overrun), as the value is dropped; the claim call never frees it itself. Taking the screen back paints the whole screen, so it runs only with interrupts on (L7): `release` asserts it, and every path that drops the object's last reference has them on (its handle table, its address space and the claim call are the only holders, and a process is torn down only with interrupts on). The object maps only whole pages that lie inside one firmware framebuffer region (Limine's memory map, type `FRAMEBUFFER`): if the screen's last page reaches past it, there is no framebuffer object (a warning), so no byte past the framebuffer memory is ever user-writable.
*Why:* two display managers, or a display manager and the kernel's log, drawing on one screen would garble it; handing the screen back early would let the kernel draw over a live mapping; never handing it back would leave a crashed display manager's last frame on screen with no log.
*Where:* `Framebuffer::claim`, `Claim`, `release`, `make`, `whole_pages_inside` kernel/src/object/framebuffer.rs; `MemoryObject::create_framebuffer` and `Drop` memory.rs; `hand_over_screen`, `take_screen_back` kernel/src/klog.rs; `framebuffer_claim` kernel/src/user/syscalls/memory.rs; `init_bootstrap` kernel/src/user/mod.rs; the `framebuffer` grant in `Ctx` user/sumi-rt/src/supervise.rs and in `check` crates/sumi-config/src/lib.rs.
*Checked by:* `fb_rules` (`framebuffer_handover_and_takeback`: the claim's geometry is the kept screen's, `stride ≥ width`, `size = stride · height · 4`; a second claim `Busy`; `WrongType`, `AccessDenied` without WRITE, `Fault` before `Busy`; not duplicable; painted through its mapping; the handle closed with the mapping kept 200 ms: still `Busy`; unmapped: the next claim succeeds; meanwhile a kernel line reaches serial and the ring while the cells drawn do not move, and after the exit the warning is logged and lines are drawn again), `framebuffer_takeback_waits_for_last_mapping` (Review Focus 2: a kernel-side claim mapped into a test address space; dropping the handle leaves the screen claimed until the mapping goes; red when the object's death does not take the screen back; each claim ends once), `framebuffer_claim_without_room_ends_once` (a claim refused for room ends once and hands nothing over; red when the claim call frees it again), `framebuffer_takeback_with_interrupts_off` (should_panic: a claimed object dropped with interrupts off; red without the assert), `framebuffer_pages_inside_firmware_region` (the last page past the region, a region starting late, none, two halves, overflowing lengths: refused; this boot's screen passes; red when only the first byte is checked), `blit_cost` (claims the 1920×1200 screen through the call), `no_debug_authority_by_default`, host tests `framebuffer_info_layout_is_stable`, `framebuffer_only_for_init_children`. **tested**

**B9. The console counts the cells it draws and repairs a half-updated cursor.**
Every printable character drawn counts one cell. The panic page (B13) is drawn on fresh consoles over the kept framebuffer, never on the one a panic may have cut short mid-write; the page's countdown moves the cursor back to its last line (`set_cursor`, clamped into range). The panic path never allocates and never waits. `start_fresh_line` (a cursor repaired before drawing on a used console) is kept and host-tested, but the kernel no longer calls it.
*Why:* a cursor left out of range would draw outside the screen; without the count no test could tell from the host that the panic reached the screen.
*Where:* `TextConsole::cells_drawn`, `start_fresh_line`, `set_cursor` crates/sumi-fbcon/src/lib.rs; `Screen::draw`, `Screen::countdown` kernel/src/panic_page.rs.
*Checked by:* host tests `counts_cells_drawn`, `fresh_line_repairs_a_half_updated_cursor`, `fresh_line_starts_a_new_line_only_mid_line`, `cursor_moves_back_to_redraw_a_line`, `degenerate_surface_is_noop`; the should_panic boots (`panic: N of N characters on screen`: the cells drawn equal the page's printable characters, the same text serial gets; required whole by `ktest::on_panic`). **tested**

**B10. The system log is a fixed ring whose tags cannot be forged, and a reader never sees a torn record.**
Every log line, the kernel's own and every process's (`log_write`, and `debug_write`, which is it at `LOG_INFO`), is kept in one ring of 512 slots of 512 bytes in the kernel's static memory: nothing is allocated to log, and the oldest record is overwritten. A record is a 40-byte header (sequence number, time, pid, app, level, tag and text lengths), a tag of at most 32 bytes and a text of at most 440 (40 + 32 + 440 = 512). A message goes to the ring whole (the screen's 160-character wrapping is the screen's alone), and a text longer than 440 bytes becomes several records, cut at whole characters, every one with the message's time. Levels are debug, info, warn, error and ok (the kernel's own); debug lines are kept but not drawn on the screen. For a process's line the kernel writes the tag (its process name), pid and app itself, so no writer can pass for another; its text is made safe for one line first (control characters, `\`, line and paragraph separators and format characters such as U+202E are escaped), so it cannot fake a second line or another tag. The name is the parent's choice, so it is held to the same: `spawn` refuses (`Invalid`) a name with a C0 or C1 control, DEL, or a bidi embedding, override or isolate (U+202A–202E, U+2066–2069; `process_name_ok`), and `klog::log_from` escapes the tag again as the text is escaped, cut to 32 bytes at a character. A record is written in one hold of the ring's lock: its slot's stamp is made odd, the words written, then the stamp made even; a reader copies the words between two reads of the stamp and drops a slot whose stamp changed or whose sequence number is not the one it asked for, so it sees a gap, never a mix of two records. `read` reads only up to the last record finished; the panic's `last_records_unlocked` reads without the lock up to the last one begun and skips one a halted core left half-written. A reader starts at sequence 0; records overwritten before it read them show as a jump in the sequence numbers, so it knows how many it missed.
*Why:* a log anyone can forge, or that hands a reader half of one record and half of another, cannot be trusted to say who did what; a log that allocates cannot report running out of memory.
*Where:* `append`, `write`, `copy_slot`, `read`, `last_records_unlocked` kernel/src/log_ring.rs; `Lines` (`flush_record`) and `log_from` kernel/src/klog.rs; `log_write` kernel/src/user/syscalls/log.rs; `spawn` user/syscalls/process.rs with `sumi_abi::process_name_ok`; `Sanitized` user/syscalls/mod.rs; `LogRecord`, `LogRecord::parse`, `LogRecordView::encode` crates/sumi-abi/src/lib.rs; `klog::log_from` kernel/src/klog.rs.
*Checked by:* host tests `log_record_layout_is_stable` (the sizes and their sum), `log_record_parse_rejects_truncation`, `log_record_parse_survives_hostile_input` (oversized lengths, 10 000 random buffers and 10 000 bent and cut valid ones: never a panic, never a record past its bytes or a limit), `process_names_refuse_controls_and_bidi`; `one_message_one_time` (a 1039-byte message is records of 439, 440 and 160 bytes with one time; 160-character pieces with their own times before the fix), `forged_process_name_stays_one_line` (a tag with a newline, ESC and U+202E is drawn and kept escaped, on one line; red before the fix), `spawn_moves_handles_atomically` (`spawn_rules` check 22: a name with each kind of refused character is `Invalid`; red before the fix); `log_ring_keeps_order_and_levels`, `log_ring_overwrites_and_counts` (a new reader starts at 0; one drained and then left behind while 1000 records go through reads from the oldest kept, `next − 512`, a gap of at least 488, and no gap after it), `log_reader_sees_gap_not_torn` and `panic_skips_half_written_record` (a writer held halfway on another core: the reader skips its slot, the panic's read skips it too; each 50 times with `--repeat`), `debug_lines_stay_off_the_screen`, `sanitized_escapes_control_characters`, `sanitized_escapes_backslash_and_format_characters`, and the user program `log_rules` (`log_rules_hold`: its records carry its own pid, app and name; levels past error are `Invalid`; a newline cannot start a second line; a 600-byte line comes back as records of 440 and 160 bytes with one time). **tested**

**B11. Only holders of the log source read the system log.**
Reading the log takes a log reader, and making one takes the log source with READ. The kernel gives the source only to init, in its bootstrap set (B3). Init passes it only to its direct children whose config grants `log_source`; the config refuses that grant anywhere else. At most 16 readers are alive in the whole system (`NoMemory` past that); a closed reader frees its place. A reader is the kernel's, charged to no job: the deferred-work thread holds a reader for a moment while it notifies it, so a reader charged to its maker's job could stay charged past its last close and its process's `SIG_EXITED` (J7); the cap bounds what the kernel holds (J2). `log_read` needs READ on the reader; a buffer that cannot hold the next record is `Invalid`, a buffer that is not writable user memory is `Fault`, and in both cases the reader does not move. The report a panic kept from the last boot (B13) is read the same way: `log_panic_report` needs READ on the log source (`AccessDenied` without, `WrongType` for another handle), returns 0 when there is none, `Invalid` for a buffer shorter than the report and `Fault` for one that is not writable user memory.
*Why:* the log holds every process's lines, so reading it is authority to see what every process says; a reader count with no bound would let one job make the kernel walk without end each time a line is logged.
*Where:* `init_bootstrap` kernel/src/user/mod.rs; `log_reader_create`, `log_read`, `log_panic_report` kernel/src/user/syscalls/log.rs; `LogSource::new_reader`, `LogReader::new`, `LogReader::read` kernel/src/object/log.rs; the `log_source` grant in `Ctx` user/sumi-rt/src/supervise.rs and in `check` crates/sumi-config/src/lib.rs (only Job and App are allowed below a supervisor).
*Checked by:* `log_rules_hold` (a reader from a source without READ, or a WAIT-only reader, is `AccessDenied`; the wrong types are `WrongType`; the 17th reader is `NoMemory` and closing one makes room; a too-small buffer is `Invalid`; `log_panic_report` without READ is `AccessDenied`, on a reader `WrongType`, and 0 in a boot after no panic), `panic_report_copy_checks_its_buffer` (none: 0; too short: `Invalid`; a kernel address: `Fault`), `log_readers_capped`, `no_debug_authority_by_default` (init's `log_source` and its rights), host test `log_source_only_for_init_children`. **tested**

**B13. A panic shows one report page, waits for a key (or counts down) and restarts by the first reset path that works; its text is kept across a warm restart.**
After B4's stop and `PANIC:` line, the panic builds one report (what, where, core, thread, uptime, build, the last 20 log records) and writes the same text to serial, into the kept page and on the screen, the page above a status row in `face` where `kernel panic` is the only red. Then it drains the keyboard controller and only then says on serial that it waits (so a key pressed after that line is never dropped), and waits as `sumi.panic=` says: `halt` (the default) polls the keyboard controller with interrupts off and restarts on any key press; `reboot:N` (N up to 86 400) counts down on the page's last line and restarts at 0 or on a key; anything else is warned about at boot (after the kept-report warning, which stays the boot log's second line) and treated as `halt`. A restart tries the FADT's reset register (I/O or memory space, found and mapped at boot), then port 0xCF9, then the keyboard controller, then a triple fault, each given 500 ms, and says on serial which it tries. The kept page is one 4 KiB page at a fixed physical address (`sumi.panic_keep=`, default 0x0400_0000, 64 MiB), taken out of the frame allocator before it hands anything out; if it is not usable RAM the kept report is off (a warning). It holds a record (magic, boot id, uptime, length, CRC-32, at most 4064 bytes of the page's text, cut at a character). At boot a valid record is copied out, the boot log's second line warns `last boot ended in a kernel panic after m:ss (file:line); bootlog --panic`, the copy is readable all that boot through `log_panic_report` (B11), and the page is cleared, so a later restart without a panic does not warn again.
*Why:* a panic that only freezes the screen tells the user nothing and leaves the machine stuck; a report lost at the restart cannot be read by the tools that come up after it.
*Where:* `panic` kernel/src/panic.rs; `init`, `show`, `wait_and_restart`, `Screen` kernel/src/panic_page.rs; `restart` kernel/src/arch/x86_64/reset.rs; `init_reset`, `reset_register` kernel/src/arch/x86_64/acpi.rs; the kept page in `pmm::init` kernel/src/mm/pmm.rs; `page`, `restart_line`, `KeptRecord`, `encode`, `decode` crates/sumi-panic; `log_panic_report` kernel/src/user/syscalls/log.rs.
*Checked by:* host tests `page_matches_the_spec_text`, `page_spans_have_their_roles`, `only_the_status_row_is_red`, `reboot_line_counts_down`, `page_without_records_or_room`, `control_characters_cannot_break_a_line`, `kept_record_layout_is_stable`, `kept_record_round_trips`, `kept_record_cuts_a_long_text_at_a_character`, `kept_record_rejects_bad_checksum`, `kept_record_rejects_every_truncated_length` (sumi-panic); ktests `panic_page_settings`, `kept_page_is_never_handed_out`, `fadt_reset_register_kept`; the `panic_halt` boot (the page drawn whole, a key sent through QEMU's monitor, the restart through the ACPI reset register, and the second boot's warning and kept report checked by `panic_page_report`) and the `panic_reboot` boot (`sumi.panic=reboot:2`, no key: restarted within 10 s, the same second-boot checks). The fallback restart paths (0xCF9, the keyboard controller, the triple fault) are not reached under QEMU, whose reset register works. **tested**

## 11. Services (phase 6)

**N1. Paths cannot climb.**
UTF-8, at most 1024 bytes, components 1–255 bytes without NUL; no `.`, `..`, empty components or trailing `/`. Only a path given to a view's root may start with `/`. Every service checks paths the same way before it acts.
*Why:* a connection to `/dev/blk0` must never reach `/`.
*Where:* `path::check` crates/sumi-proto/src/path.rs:46; used by `sumi-ns` and `sumi_ns::admission`.
*Checked by:* `path_accepts`, `path_rejects` (with 10 000 random paths), `bad_paths_are_refused_everywhere`, `ns_rules` (check 3: `/svc/../boot` is `BAD_PATH`), `selftest` `narrowing`. **tested**

**N2. A derived view can only narrow.**
A child's view (`Derive`) holds only nodes of `nsd`'s own tree kept from the parent's view (linked live, not copied; a path inside a mount is `NOT_FOUND`), plus mounts the parent adds from its own connections. An `add` inside a kept path is `BAD_PATH`. Derived views never have a bind scope, so nothing is ever bound into one. The requester pays a deposit from its own quota, at least one page; `nsd` closes the quota and keeps none.
*Why:* a spawner could otherwise hand a child more than it has, or make `nsd` hold memory at its own cost.
*Where:* `Namespace::derive` crates/sumi-ns/src/lib.rs:890; `State::derive` crates/sumi-ns/src/server.rs:690; the deposit, `Charged::take` user/nsd/src/main.rs:62.
*Checked by:* `a_derived_view_cannot_reach_what_its_parent_could_not`, `keep_of_a_path_inside_a_mount_is_not_found`, `add_inside_a_kept_path_is_bad_path`, `bind_on_a_derived_view_is_denied`, `derive_takes_a_deposit_and_frees_it_with_the_view`, `derive_pays_for_the_views_size`, `ns_rules` (checks 3–4), `selftest` `narrowing`. **tested**

**N3. Only a scope holder binds names, only within its scope; a mount belongs to whoever bound it.**
`Bind` and `Unbind` work only on a connection with a bind scope, and only below it: `devd` has `/dev`, supervisors the `bind` path their config names (`/svc`). `BindScope` can only narrow a scope. Only the binding connection may rebind or unbind its mount; when it closes, the name stays as a dead, ownerless node that a later bind by anyone whose scope covers it revives.
*Why:* a service could otherwise hijack `/dev/kbd0` and capture keystrokes.
*Where:* `Namespace::bind`, `unbind`, `owner_closed` crates/sumi-ns/src/lib.rs:736, :819, :862; `State::bind_scope` server.rs:879.
*Checked by:* `bind_outside_its_scope_is_denied`, `a_rebind_by_another_owner_is_denied_until_the_owner_closes`, `unbind_leaves_a_dead_node_that_a_later_bind_revives`, `a_mount_whose_server_closed_is_dead_until_rebound`, `bind_unbind_and_scopes`, `ns_rules` (checks 5, 7). **tested**

**N4. `on_behalf_of` is trusted only on a mount connection.**
`nsd` stamps the opener on every open it forwards into a mount (an open forwarded to `nsd` itself counts for its `on_behalf_of`). A server trusts the field only on its `outgoing`, whose other end only `nsd` holds; on any connection it accepted, the field is dropped before its handler sees the open.
*Why:* anywhere else any client could write it and impersonate another.
*Where:* `Admission::open` crates/sumi-ns/src/admission.rs:85; `State::open` server.rs:595.
*Checked by:* `an_open_on_outgoing_passes_the_stamp_nsd_forwarded`, `a_forged_on_behalf_of_on_an_accepted_connection_is_dropped`, `an_open_forwarded_to_nsd_itself_counts_for_its_on_behalf_of`, `ns_rules` (checks 2, 9). **tested**

**N5. `nsd` never blocks on a server and bounds what clients make it hold.**
A forward that fails (the server is gone, its queue is full, it has no memory) is answered `UNAVAILABLE` by `nsd` itself. Anything a server writes into its mount connection is read and discarded, its handles closed; `PEER_CLOSED` makes the mount dead. Per client app at most 64 directory connections and 64 derived views (`CONNECTIONS_PER_APP`; the app the kernel stamps, I4, or a forwarded open's `on_behalf_of`'s, so a program's processes and sub-jobs share them); at most 3072 client handles in all (N7). Every service's serving helper (`sumi_ns::admission`, `sumi-rt`'s `Server`) accepts at most the same 64 connections per client app, adopted ones included. `nsd` is single-threaded and reads one message per packet, so one busy client cannot starve the others.
*Why:* everyone depends on `nsd`; one bad server or client must not stall or exhaust it.
*Where:* `State::open` crates/sumi-ns/src/server.rs:595; `mount_failure` server.rs:226; `nsd`'s `apply` and `mount` user/nsd/src/main.rs:196, :318.
*Checked by:* `a_mount_whose_server_closed_answers_unavailable`, `directory_connections_per_app_are_capped`, `client_connections_are_capped_in_all`, `views_per_app_are_capped`, `one_app_gets_one_allowance`, `adopted_connections_share_the_allowance`, `the_per_app_cap_refuses_the_65th`, `selftest` `app_allowance`, `ns_rules` (checks 6–8); the kernel half (C5). **tested**

**N6. `nsd` is never restarted; if it ends, the system stops.**
`init` starts it first, outside the config, in a job with fixed limits (`NSD_LIMITS`: `sumi_ns::NSD_CAP_KERNEL_BYTES` 8 MiB, `NSD_CAP_FRAMES` 8192, 1 process, 1 thread, level 24) and the reserve `sumi_ns::nsd_reserve()` (7066 frames, 5 MiB; V5), so its memory is its own. If it ends, `init` logs `namespace service nsd ended … system stopped`, kills the `system` job and waits forever.
*Why:* every namespace handle dies with it and nothing could rebuild them consistently.
*Where:* `start_nsd`, `nsd_ended` user/init/src/main.rs:236, :313; `NSD_LIMITS` :57.
*Checked by:* nothing ends `nsd` on purpose; both boots fail at once on that log line, which shows only that `nsd` stayed up. **untested**

**N7. Every handle and heap byte `nsd` keeps for someone is paid from a pool.**
Handles: clients 3072 in all, at most 512 per app (`CLIENT_HANDLES_PER_APP`; a derived view costs 1 + its adds); init's admin connection 128; other scope holders 384 in all, at most 128 per app (`SCOPE_HANDLES_PER_APP`); 512 left for `nsd`'s own (its bootstrap handles, a message's 16 handles while it handles it, a deposit's quota and memory object). Only the admin connection and the `/boot` mount are unpaid; a bind whose payer is at its cap is `NoMemory` and leaves the old mount, except that a payer at its cap may rebind its own mount in place. Heap: a derived view is at most 64 KiB (16 pages); the bytes of live nodes and views are counted until each node is freed: clients 12 MiB in all and at most 2 MiB per app (`CLIENT_NODE_BYTES_PER_APP`), init 2 MiB, other scope holders 2 MiB. `nsd_reserve()` derives `nsd`'s reserve from these budgets (frames ×1.6, kernel bytes at `KERNEL_BYTES_PER_HANDLE_MAX` = 1024 a handle).
*Why:* one pool would let clients lock init out of `Bind` and supervisors out of rebinding a restarted service; `nsd`'s heap must stay bounded because its death is unrecoverable (N6).
*Where:* the constants crates/sumi-ns/src/lib.rs:45–95 (the 512 left asserted at compile time, :75); `State::take` server.rs:378; `State::check` server.rs:525 ("no unpaid mount besides `/boot`", a `debug_assert!`, so it runs in host tests, not in `nsd`).
*Checked by:* `the_pools_leave_nsd_room_in_its_handle_table`, `the_pools_count_exactly_what_nsd_holds`, `derive_adds_count_against_the_handle_caps`, `scope_holders_have_a_pool_of_their_own`, `a_scope_holder_is_capped_and_init_keeps_room`, `a_rebind_by_another_app_at_its_cap_is_refused`, `binds_are_charged_and_refused_at_their_budget`, `a_views_size_is_capped`, `derived_view_bytes_are_budgeted`, `one_client_app_is_capped_at_its_share_of_the_bytes`, `views_and_handles_are_counted_per_app`, `nsd_reserve_covers_its_budgets`, `per_handle_bound_holds`, `a_chain_of_derives_cannot_pin_bytes_past_the_budget`. **tested**

**N8. A `NODE` open is accepted only on `outgoing`, and `nsd` forwards none.**
A service admits a `NODE` open only on its `outgoing`, where its supervisor asks for the node to bind; on any connection it accepted, the open is `ACCESS_DENIED` before its handler sees it. `nsd` refuses a `NODE` open that resolves into a mount, from anyone, with `ACCESS_DENIED` (a `NODE` open of one of `nsd`'s own directories is served as a plain one).
*Why:* forwarded, a client's `NODE` open would arrive on `outgoing` and be trusted; with a node connection a client could open past the caps (for example a second reader of an input node).
*Where:* `Admission::open` crates/sumi-ns/src/admission.rs:85; `State::open` crates/sumi-ns/src/server.rs:595 (the refusal at :629).
*Checked by:* `a_node_open_is_admitted_only_on_outgoing`, `a_node_open_into_a_mount_is_refused_not_forwarded`, `selftest` `node_refused`. **tested**

**N9. A service ends `outgoing` only on `PEER_CLOSED`, and its own trouble stalls instead of spinning.**
In `serve::Server` (every service but `nsd`): a failed reply write sheds that client's connection; a read that finds nothing carries on; only `PEER_CLOSED` closes `outgoing` or a connection. A read or watch that fails for the service's own trouble (`NoMemory`: its table or job is full) is logged and stalls that channel: its message stays queued, nothing watches it, and it is watched again only after the server has let go of something. `nsd` follows the same rules for itself, except that it never sheds init's or a scope holder's connection but for `PEER_CLOSED`.
*Why:* a service that closed `outgoing` for anything else would vanish from the namespace while it runs; one that retried at once would busy-loop.
*Where:* `serve_failure` crates/sumi-ns/src/admission.rs:39; `Server::failed`, `retry` user/sumi-rt/src/serve.rs:253, :281; `State::on_failure` crates/sumi-ns/src/server.rs:346 and `retry` user/nsd/src/main.rs:166.
*Checked by:* `serve_failures`, `a_failed_call_sheds_only_a_client_that_is_gone` (the decisions). No boot reaches a stall. **tested** (the stall-and-retry loop **untested**)

**N10. Services decide by capability; only the privilege service (when it exists) decides by user and group; the file system's owner/group/mode checks are the planned exception.**
A service decides what a client may do by the connection it holds (how it was opened, and what the namespace let the client reach), never by the uid, gid or groups in the stamp. No service compares a uid with 0 or treats root as special. The privilege service, which arrives with accounts, is to be the one place that maps users and groups to capabilities (for drivers, by handing out `/admin/devices` grants by its policy); the file system's owner/group/mode checks will be the one planned exception (hardening spec §5).
*Why:* a power hidden behind "uid 0" is ambient authority: everything running as root would hold it, and nothing could hold it narrowly. A connection can be given, narrowed and taken away one at a time.
*Where:* every service's handler (`devd`'s `Control` user/devd/src/main.rs, `init`, `nsd`, the drivers, `echo`, `keeper`); none of them reads `Stamp::uid`, `gid` or `groups`.
*Checked by:* nothing; review only. **convention**

**V1. Supervisors restart by policy, back off and give up.**
Policies `always`, `on-crash` (killed or a nonzero exit) and `never`. The n-th restart within the window waits min(100 ms × 2^(n−1), 5 s) by default; if a child ends while `max_restarts` restarts (default 5) already lie within the window (default 60 s, sliding), the supervisor gives up on it. A start that fails counts as a crash, so a crash loop ends at the cap. Backoff is measured from after the old job has drained.
*Why:* prevents restart storms.
*Where:* `Supervisor::exited`, `Policy::backoff` crates/sumi-supervise/src/lib.rs:206, :97; the defaults crates/sumi-config/src/lib.rs:50–59; `Children` user/sumi-rt/src/supervise.rs:610.
*Checked by:* `backoff_sequence`, `backoff_stops_at_its_maximum`, `cap_root_gives_up`, `window_slides`, `on_crash_clean_exit_stays_down`, `never_stays_down`, `always_restarts_clean_exit`, `selftest` `crashy_backoff_and_give_up` (lower bounds only), the services boot (`init  gave up on crashy`); the normal boot fails on any `crashed (` or `gave up on` line. **tested**

**V2. Every instance runs in a fresh job, which must be empty after it exits.**
After an instance ends, its supervisor kills its job and polls the job's usage every 20 ms for up to 1 s; if processes, threads or frames remain it logs `<name>'s job still holds …`, and both boots fail on that line. Kernel bytes are shown, not checked.
*Why:* catches leaks on the restart path.
*Where:* `after_exit` user/sumi-rt/src/supervise.rs:534; `SERVICES_FAIL_ON` xtask/src/main.rs:464.
*Checked by:* kernel `job_usage` (`spawn_then_exit_restores_usage`); every restart in the services boot (crashy, flaky, the driver restarts) passes through it. **tested**

**V3. The config is all or nothing and never widens authority.**
Any error in `services.conf` starts nothing from it (`init` logs `services.conf:N: reason`); the same for `drivers.conf` and `devd`. A child's `ns` must lie inside its parent's view, its `bind` and `publish` inside its parent's bind scope; authorities go only to `init`'s direct children. A keep inside a keep is refused (stricter than the spec). The text is untrusted: errors, never panics.
*Why:* a half-started system is hard to reason about; authority must not grow down the tree.
*Where:* `parse`, `Config::check`, `check_drivers` crates/sumi-config/src/lib.rs:677, :752, :841; `config` user/init/src/main.rs:285.
*Checked by:* `authority_grants_only_below_init`, `ns_inside_the_parents_view`, `bind_inside_the_parents_bind_scope`, `publish_inside_the_parents_bind_scope`, `nested_keep_paths_are_refused`, `drivers_conf_rules`, `random_texts_never_panic`, `shipped_configs_load`; both boots fail on `init  services.conf:`. **tested**

**V4. A supervisor that gives up escalates; init and the device manager do not.**
When a `supervisor` gives up on a child, it stops every other running child (in reverse start order: kill its job, wait up to 1 s, clean up, log `stopped <name>`) and exits with code 3, so its own supervisor sees a crash and applies its policy. `init` and `devd` give up on that child only, and the rest carry on.
*Why:* stops one bad subtree from taking the system down, while a supervisor whose subtree is broken is itself restarted.
*Where:* `Supervisor::exited` crates/sumi-supervise/src/lib.rs:206 (`Stop` :249, `Escalate` :257); `EXIT_ESCALATE` :37; `Children::apply` user/sumi-rt/src/supervise.rs:766 (`Stop` :796); user/supervisor/src/main.rs:105, :116.
*Checked by:* `cap_escalates`; the services boot (`flaky  alwayscrash crashed (exited with 1); gave up, escalating`, `flaky  stopped echo2`, `init  flaky crashed (exited with 3)`), which fails at once if `flaky` ends with any other `supervisor` code (1, 2, 4, 5, 6, 101) or is killed (`SERVICES_BOOT`, `SERVICES_BOOT_FAIL_ON` xtask/src/main.rs:513, :599). Only the first `flaky` instance's exit code is seen. **tested**

**V5. The services that are never restarted keep memory by reservation.**
`nsd`, `init`, `devd` and the drivers are never restarted on purpose, so each holds a reserve (J9) that nothing beside it can take, and caps may sum past the machine. `nsd`'s job reserves `sumi_ns::nsd_reserve()` (7066 frames, 5 MiB), derived from its budgets (N7). `init` runs in the root job itself and so cannot have a reserved leaf job: it makes `system` with frames and kernel bytes capped at what the root has left less `INIT_RESERVE_*` (2048 frames, 4 MiB; measured about 520 frames and under 1 MiB), so everything below `system` together leaves `init` that much. `devd` reserves 2048 frames and 4 MiB in its config (its own leaf's 512 frames and 1 MiB, V6, plus its drivers' 576 frames, with margin); `i8042` reserves 64 frames and 256 KiB, `virtio-blk` 512 frames and 1 MiB, inside `devd`'s job. A config is refused if a node's exact reserve is above its exact cap of the same kind (or a share reserve above a share cap).
*Why:* one leaking app could otherwise take the root's frames or kernel bytes, and with them `nsd`'s next heap chunk; `nsd` and `init` then stop and the boot ends. Caps that had to sum below the root's pools were fragile and wasted memory on a big machine.
*Where:* `NSD_LIMITS`, `system_limits` user/init/src/main.rs:57, :219; `INIT_RESERVE_FRAMES` crates/sumi-config/src/lib.rs:71; `check_reserves` lib.rs:914; `nsd_reserve` crates/sumi-ns/src/lib.rs:114; user/conf/services.conf (`devd`), user/conf/drivers.conf, user/testconf/services.conf.
*Checked by:* `reserves_fit` (crates/sumi-config/src/tests.rs:923, run by `shipped_configs_load` on both configs with the shipped drivers.conf: `nsd_reserve()`, `INIT_RESERVE_*`, every exact reserve, every leaf's and every driver's reserve sum to at most the root's pools under QEMU's 512 MiB, 98 000 frames and 56 MiB, a hand copy; and every exact cap holds its own leaf's reserve and its children's), `reserves_fit_catches_what_does_not`, `exact_reserve_above_cap_is_refused`, `nsd_reserve_covers_its_budgets`, the reservation ktests (J9). **tested**

**V6. Each child of a supervisor has a cap (50% of its supervisor's by default), and a supervisor's own process runs in a reserved leaf job.**
`start_steps` first does the steps the supervisor pays for itself (its debug-log duplicate, the program's ELF, the view), then reads its job's caps in force (`job_info`, J10) and makes each child's job with the node's `limits` resolved against them: `frames:75%` is `floor(cap in force × 75 / 100)` of the same kind, a reserve share likewise, and a missing `frames` or `kernel_bytes` cap is `DEFAULT_CHILD_SHARE` (50) percent of the cap in force, never "no limit beyond the parent's". For a supervisor or a `grants = job` node it then makes a leaf job below the child's job, with no caps of its own and a reserve of `SELF_RESERVE_FRAMES` (512) and `SELF_RESERVE_KERNEL_BYTES` (1 MiB), in the child's app; the process is spawned into the leaf and the leaf's handle closed. The child's `job` handle and the supervisor's `Running::job` name the child's job, so killing it ends the leaf too. Drivers get no leaf (`devd` is a supervisor in this sense: it gets one). So children that fill their supervisor's cap, in frames or in kernel bytes, cannot take what the supervisor itself needs to restart, give up, stop and escalate; a start then fails only at the steps its job pays for (`job`, `leaf`, `spawn`).
*Why:* one app could otherwise take its supervisor down, and with it every sibling.
*Where:* `start_steps`, `LEAF_LIMITS` user/sumi-rt/src/supervise.rs:360, :58; `Limits::to_job_limits`, `Node::runs_in_leaf`, `DEFAULT_CHILD_SHARE` crates/sumi-config/src/lib.rs:211, :291, :63.
*Checked by:* `percent_resolves_against_the_cap_in_force` (Review Focus 5), `limits_take_percentages`, `reserve_items_parse`; `selftest` `default_cap_and_frames_cap` (its job's cap in force is exactly half the `tests` cap, and filling it runs out at that cap); the services boot's `hogs` check: `hog` (caps `frames:100% kernel_bytes:100%`) fills `hogs`' frames (memory objects) and kernel bytes (channels, then messages in them, until `NoMemory`) and logs `full at <N> frames, <M> channels and <K> messages (<B> bytes)`, after which `hogcrash`'s restarts cannot even be started, and `supervisor` still logs `hogcrash crashed (not started); gave up, escalating` and `stopped hog`, and `init` sees `hogs crashed (exited with 3)`; the boot fails at once on `hogs crashed (exited with 101)` or `(killed`, and on a start of `hogcrash` failing at a step `supervisor` pays for itself (`debug_log`, `derive`, `program`), which is where it fails without either half of the leaf's reserve (checked: with the leaf's `reserve_frames` alone set to 0, `hogs  cannot start hogcrash: program: NoMemory` fails the boot; with its `reserve_kernel_bytes` alone set to 0, `hogs  cannot start hogcrash: program: PeerClosed` does) (`SERVICES_BOOT`, `SERVICES_BOOT_FAIL_ON` xtask/src/main.rs). **tested**

**D1. Each driver gets exactly its device and nothing else.**
`devd` creates that device's objects (I/O ports and ISA interrupts for `i8042`; MMIO per memory BAR, one MSI interrupt and a DMA duplicate for a virtio function) and passes them in one `device` message, with no namespace (no `ns` connection, J11) and its `outgoing`: no authority, no PCI configuration access, no other job. A `drivers.conf` section takes no `grants` or `ns`.
*Why:* a driver bug must not reach other devices.
*Where:* `i8042_objects`, `virtio_objects` user/devd/src/main.rs:187, :263; the drivers' context (no authority) :801; `Key::allowed` (no `ns`, `bind` or `grants` for a driver) crates/sumi-config/src/lib.rs:367.
*Checked by:* the kernel's one-holder rule (X2); `selftest` `devices_list` shows each driver on its device. Nothing checks "exactly". **untested**

**D2. A driver restart cannot let a device write into stale memory.**
`devd` keeps its own DMA handle for each driver instance. When the instance ends, that handle is closed before anything else (X9: bus mastering off, then the pins released). The next instance's objects are built with its DMA object first (`Busy` until the old one is gone), and the device is reset before bus mastering is turned on again.
*Why:* the next instance's device could otherwise DMA into old queue addresses.
*Where:* the `ended` hook user/devd/src/main.rs:436; `virtio_objects` :263; `Dma::drop` kernel/src/object/dma.rs:164.
*Checked by:* `dma_quarantine_order`, `dma_survives_one_handle`, `selftest` `blk_driver_restart_mid_io` (a restart in mid-I/O: every reply is right, and the disk serves again). **tested**

**D3. An input node has one reader, and input queues are bounded.**
A second open of `/dev/kbd0` (or `/dev/mouse0`) while it has a reader gets `BUSY`; when the reader closes, a new one may open. At most 1024 events wait for a reader; more are dropped, logged once per episode.
*Why:* keystrokes include passwords; a reader that never reads must not grow the driver's memory.
*Where:* `Nodes::open` crates/sumi-input/src/lib.rs:214 (`BUSY` :243); `PENDING_MAX` :37.
*Checked by:* `one_reader_per_node_and_a_second_is_busy`, `the_reader_closing_lets_a_new_reader_in`, `the_queue_is_bounded_and_a_full_one_is_logged_once`, `a_reader_that_cannot_take_events_is_logged_once_per_episode`, `selftest` `kbd_busy`. **tested**

**D4. The device is untrusted input to `virtio-blk`.**
Every region the device names (its virtio structures, the MSI-X table) must fit inside its BAR, checked with 64-bit sums before it is touched. The notify address is computed without overflow and must lie in the notify region; an odd one is refused. The used ring is read at most one queue's worth per call, entries that name no chain in flight are skipped, and the length the device reports is clamped to the chain's writable length; a short transfer is `IO`.
*Why:* a buggy or hostile device must not make the driver read or write outside its mappings, loop, or report data it never wrote.
*Where:* `Region::fits`, `Caps::notify_at` crates/sumi-virtio/src/pci.rs:52, :92; `SplitQueue::take_used` crates/sumi-virtio/src/queue.rs:164; `Blk::outcome` crates/sumi-blk/src/lib.rs:756; `Bars::region` and the notify check user/virtio-blk/src/main.rs:116, :236–244.
*Checked by:* `regions_must_fit_their_bar`, `notify_addresses_are_checked`, `bogus_used_entries_are_skipped`, `a_used_index_far_ahead_is_bounded`, `device_errors`, `bogus_used_entries_are_ignored`, `random_images_never_panic`, `random_mutations_never_panic` (sumi-virtio), `random_traffic_never_panics_and_releases_everything`. The odd-notify refusal is not tested. **tested**

**D5. PCI bring-up goes in a safe order, and BARs are sized with decoding off.**
For a virtio function, `devd` creates the DMA object first (so the previous instance's quarantine is done and nothing else writes the command register), sizes the BARs with memory and I/O decoding and bus mastering off (each BAR written all-ones, read back, restored; a 64-bit BAR takes the next register; a 64-bit BAR 5 is refused), maps the memory BARs, turns MSI-X on, turns memory decoding on, resets the device (status 0, read back within 100 ms), and only then turns on bus mastering and INTx-disable.
*Why:* a device decoding a half-written address, or mastering the bus before it is reset, could write anywhere.
*Where:* `virtio_objects`, `virtio_reset` user/devd/src/main.rs:263, :225; `size_bars` user/devd/src/pci.rs:152; `size_all` crates/sumi-pci/src/lib.rs:37; `reset` crates/sumi-virtio/src/lib.rs:103.
*Checked by:* `qemus_virtio_blk_layout`, `a_64_bit_bar_5_is_refused_not_truncated`, `an_io_bar_decodes_16_bits`, `absent_bars_are_none`, `an_error_ends_sizing`, `random_registers_never_panic` (sumi-pci); `reset_times_out_on_a_device_that_never_clears` and the other reset tests (sumi-virtio). Every boot runs the order, and `blk_driver_restart_mid_io` runs it again, but nothing checks the order itself. Sizing and reset **tested**; order **untested**

**D6. Restarting a driver needs the control connection or a grant from it; `/svc/devices` only lists.**
`devd` decides what a connection may do by how it was opened. One opened at `/svc/devices` (an open of `""` on its `outgoing`) may only `List`: `Restart` and `Grant` are `ACCESS_DENIED`. The control node is a `NODE` open of `admin` on `outgoing`, which only its supervisor can send (N8); `init` binds it at `/admin/devices` before `devd` runs, and only opens of `""` on it (what `nsd` forwards for `/admin/devices`) are accepted, as control connections. Any other open on `outgoing`, `/svc/devices/admin` included, is `NOT_FOUND`. A control connection may `List`, `Restart` and `Grant { name, action }` (only `ACTION_RESTART`): a grant is a new channel whose server end `devd` serves (`Server::adopt`, counted for the requester's app, so `NoMemory` at that app's cap with both ends closed). A grant allows exactly one successful `Restart` of its driver. Any other request, a `Restart` naming another driver, and any `Restart` once one has succeeded are `ACCESS_DENIED`; a malformed `Restart` gets its decode status (`BAD_MESSAGE`), and a `Restart` that finds the driver not running gets `UNAVAILABLE`, and neither spends the grant. It outlives the control connection it came from. No view in the normal configuration keeps `/`, `/admin` or `/admin/devices`, so there only a driver's own policy restarts it. `devd` reads no uid or gid (N10).
*Why:* anyone whose view has `/svc/devices` (every app's) could otherwise kill any driver, and each restart counts toward the driver's cap, so a few calls would make `devd` give up on it for good.
*Where:* `Access`, `Control` (`open`, `request`, `grant`, `granted`) and `serve_grants` user/devd/src/main.rs:448, :480, :670; node pairs published before the bare path in `start_steps` user/sumi-rt/src/supervise.rs:360; a service's node pairs in `publish` crates/sumi-config/src/lib.rs:539; `devd`'s `publish` in user/conf/services.conf and user/testconf/services.conf.
*Checked by:* `admin_devices_is_in_no_shipped_view`, `service_publish_takes_node_pairs`, `shipped_configs_load` (host); `selftest` `devices_split` (`Restart` and `Grant` on `/svc/devices` are `ACCESS_DENIED`, the driver keeps its pid, `/svc/devices/admin` is `NOT_FOUND`), `grant_once` (a grant restarts `i8042` once, after its control connection closed, and refuses everything else; 4096 grants refused at the app's cap leave `devd` room, which a refusal path leaking its ends fails; grants count for the app and are given back when closed), `blk_driver_restart_mid_io` and `driver_restart` (through `/admin/devices`). **tested**

**P1. Every message is untrusted and fully decoded.**
Hand-written decoders return errors and never panic, index out of range or loop without bound. Services answer `BAD_MESSAGE` (an `Open` without a server end gets nothing). `sumi_rt::call` discards a reply with an unexpected transaction id and closes its handles.
*Why:* a hostile client must not crash or confuse `nsd`, init or the device manager.
*Where:* crates/sumi-proto (every message's `decode`); `State::handle` crates/sumi-ns/src/server.rs:485; `call` user/sumi-rt/src/call.rs:64.
*Checked by:* sumi-proto's per-message checks (every truncation is `BAD_MESSAGE`, 10 000 random inputs per decoder), `ns_hostile_requests`, `ns_rules` (check 8, `nsd_survives_garbage`), `call_rules`. **tested**

## 12. Third-party code

**T1. brush is pinned to one upstream commit, and every change to it is written down.**
Fude is built on brush (the Rust bash-compatible shell). Its source lives in the repository at a single pinned upstream commit, not a tag or a moving branch. A provenance file next to it gives the upstream URL, that commit, how to update, and a list of every Sumi patch made to it. Updating brush is a deliberate commit that changes the pin and re-runs brush's own tests.
*Why:* a tag or branch can move under us; without the pin and the patch list nobody can tell what code the shell actually runs, or redo the patches after an update.
*Where:* `third_party/brush/` and `third_party/brush/SUMI.md`, pinned at upstream `cb5e642` (2026-12-04), merged on `main` and into `phase6`. One Sumi patch so far (`d2ff784`, highlighting), listed there.
*Checked by:* nothing automatic yet; a later check could compare the vendored tree against the pinned upstream commit plus the listed patches. **convention**

---

## Trust assumptions

What the design deliberately does not protect against. Each is a known hole, not a bug.

1. **No IOMMU.** `devd` and every DMA-capable driver can reach all physical memory, and can make their device raise any interrupt vector through its MSI-X table. Driver isolation protects against driver bugs, not hostile drivers.
2. **PCI configuration is not owned per device.** Any HARDWARE holder can write any device's configuration (or reset the machine through the keyboard controller). `devd` is trusted not to.
3. **Init is trusted.** It holds the root job, the identity authority and the hardware authority, and is trusted to hand them only to the right services.
4. **The boot chain is trusted.** Limine, the kernel image, the ramdisk and the command line (`sumi.sip=off`) are not signed or verified.
5. **ACPI tables are believed.** They are parsed defensively, but their contents (I/O APIC address, interrupt overrides) are taken as true.
6. **uid 0 means nothing to the kernel.** It checks handles only; Unix permission rules are applied by services from the stamp, and must be right there.
7. **No kernel-wide revocation.** A service takes back what it gave only by closing its channel ends.
8. **Shared memory may be torn.** A reader of a shared object can see a half-written update; it is only guaranteed not to fault.
9. **Accounting has small known gaps.** A job's heap is charged in whole pages and at every instant the pages it holds are at most its charge, so Σ charges ≤ the root's cap (56 MiB) < the heap (64 MiB) − the kernel reserve (8 MiB), and the reserve covers only the kernel's own uncharged allocations (J1, J2: measured). The gaps left: the physical-range claims (a `Vec` that grows by doubling, under `HARDWARE`) and the kernel-stack free list are the kernel's own, not charged, and the `THREADS` tree's share per thread is an estimate of the kernel pages a thread's entry takes; a dead job's pages and charges keep their claim until they go (its reserve comes back at its death, J9), and a `Weak` to an object keeps the object's block, and its job's charge, until it is dropped; a reader losing a race holds up to 64 KiB uncharged for a moment. `nsd`'s byte counts understate its real heap by up to 1.6×, and a view's deposit is freed while views derived from it keep its nodes.
10. **No general priority inheritance.** User-on-user priority inversion is possible; only the kernel's own threads are protected.
11. **Some checks compile out.** "Memory object dropped while mapped", "job charge released twice" and `nsd`'s "no unpaid mount besides `/boot`" are `debug_assert`s, inactive in kernel and user builds; they hold by construction.
12. **SMAP and SMEP depend on the CPU.** Without them the kernel warns and runs unprotected.
13. **Bind scopes are trusted.** Whoever holds a scope may bind anything under it.
14. **All services run as uid 0** in phase 6: every supervisor spawns with its own identity, and nobody is given the identity authority.

## Open gaps

Rules that hold today only by convention, or that no test checks, and known ways to break a rule's intent. These are the first candidates for an assert, a test, a fuzzer or a design decision. The four holes of the phase 7 design agenda (handle slots that retire, interrupt-context `notify` cost, caps that were not reservations, a driver restart anyone could ask for) were closed by the hardening round (H3, H8; S13, L7, W2, W7, W8; J9–J11, V5, V6; D6, N10); what that round left open is listed here and in docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md ("Phase 7: consoles").

- S1: no per-core reference across a switch. **Convention.**
- S7: no lock held across a switch. **Convention.**
- L3: never two address-space locks. **Convention.**
- L6: the lock order. **Convention**, with no lock-order checker.
- J2: the kernel reserve is measured (per-test peaks of the kernel's own pages, logged by the harness), not asserted; and the buddy allocator can refuse a kernel block above a page when the free pages are scattered between jobs' pages (the reserve is a count of pages, not of a contiguous block). Every such block a user call can reach is fallible or reserved up front (audited in phase 7a Task 3b's fix round, J2), so a refusal fails a call; a new infallible one would bring the panic back, and only review catches it. **Measured, not asserted.**
- M4: the TLB shootdown in `map_object`'s rollback. No multi-core test.
- X3: ISA lines are refused by number, not GSI. A firmware override onto GSI 2 or 4 would not be caught.
- X7: "the interrupt path never allocates". Not asserted.
- X8: PCI configuration lock atomicity. No concurrency test.
- B2: a missing ramdisk or `bin/init` panics at boot; no boot tests it.
- B4: the second-core and nested panic paths. Untested.
- B13: the kept page's fixed address is checked under QEMU only (OVMF and Limine leave 64 MiB alone across a warm restart there); other firmware may place itself there, which turns the kept report off with a warning, or may overwrite it across the restart, which loses the report (its CRC fails). The restart's fallback paths (0xCF9, the keyboard controller, a triple fault) are untested.
- W3: `port_wait` copies its packet to user memory with interrupts off. Like the futex word read, this relies on the fault-tolerant copy taking no lock.
- N6: `nsd` ending stops the system; nothing ends it on purpose to check. **Untested.**
- N7: `State::check` ("no unpaid mount besides `/boot`") is a `debug_assert!`: it runs in host tests, not in `nsd`.
- N9: `serve::Server`'s stall-and-retry loop: no boot reaches it (follow-ups, "User runtime and protocols").
- N10: services decide by capability, never by uid or groups. **Convention**, review only.
- N5, D6: every `/admin/devices` control connection reaches `devd` as an open `nsd` forwarded on its node connection, so they all count for `nsd`'s app: together at most 64, shared by every holder of the path. Harmless while only `tests` and `selftest` have it; to be fixed before the privilege service hands out the path (follow-ups, "Phase 7: consoles").
- D6: `devd`'s decision of what each kind of connection may do is checked only at ring 3, by `selftest`'s `devices_split` and `grant_once`; no host test goes through every request on every kind.
- V5: `reserves_fit` sums the shipped reserves against hand copies of the root's pools under QEMU's 512 MiB (98 000 frames, 56 MiB), and `INIT_RESERVE_*` is a margin over a measurement, with no check of `init`'s use at run time. It counts exact reserves and exact caps only: a share (`%`) reserve, a share cap and the default 50% cap are not checked against the pools or against each other (the config check refuses only a reserve above a cap of the same form).
- D1: "exactly its device": nothing checks it.
- D4, D5: the odd-notify refusal and the bring-up order are not tested.
- **L7 beyond these locks.** L7 counts steps under waiter lists, futex buckets, observer lists, ports, the deferred-work thread and interrupt context, and the handle-table holds of the calls that wake or move handles. Everything else it leaves, in one list (the follow-ups file points here):
  - A handle table that grows copies its slots (up to `HANDLE_TABLE_MAX`, 4096) and allocates with its lock held: a bounded stretch with interrupts off, not counted in steps.
  - A channel write's cycle check walks at most 64 owners under `OWNER_LOCK`.
  - A futex wake's whole walk (interrupts on between batches) still grows with every waiter hashed to its bucket, of any process, as in Linux: another program can slow a wake, though not stall a core.
  - `preempt`'s interrupts-off work is shown constant in the number of cores by reading only; `interrupts_off_budget` does not measure it. Nor does anything measure a stream round's hold of the stream's state lock (one memcpy of at most 4 KiB, not a counted step; shown constant by reading `End::write_with` and `End::read_with`). No other spinning lock has been audited or measured.
  - A wait for one of the covered locks is bounded by one hold per other core, so it grows with the number of cores (not with anything users hold); under a hypervisor that deschedules a virtual core while it waits its turn, every core queued behind it waits too (the known weakness of ticket locks, which Linux's paravirtual queued spinlocks work around). Neither is measured.
  - The deferred-work thread is not pinned (S13): stolen by another core, it does its core's timer and interrupt work at level 32 there, so one core's users who keep arming timers that are almost due can keep another core busy. Pin it, or keep stating why that is acceptable.
  - A job's list of processes is still scanned from its head for each batch (`next_batch`, by pid; a pid is taken before its process is listed, so the list need not be in pid order), and a process leaving it is found by a scan (`remove_process`): a kill's, `for_each_pid`'s, `find_process`'s and a process end's holds grow with the job's processes (each batch's scanned entry counts a step). A suspend no longer walks processes. Give the processes the children's kind of list, or keep this note.
  - A thread that ends leaves its process's list of live threads by a scan for its entry (`thread_ending`, under the list's lock with interrupts off): once per thread end, a hold that grows with the process's live threads. Give each thread its entry's place (as children have), or keep this note.
  - A notify has no "linked before it began" cutoff (W2): each hold is bounded, but one notify's whole length, run at level 32 by the deferred-work thread for a timer or an interrupt, is not bounded by the observations present when it began. Give observations the cutoff `wake_all` uses, or keep this note.

  The rest of "L7 outside the deferred-work thread" (futex buckets, `Port::wake_all`, cancels and wakes under a sender's table lock) was closed by Task 8b of the hardening round; the kernel heap's walk and unfair lock by phase 7a Task 3 (size classes over a buddy allocator, behind the ticket lock).
- **`devdemo`'s retry paths.** Its retry after a lost device and after a read error other than `PeerClosed` is reached by no boot (the normal boot runs only its happy path), and if its own timer or watch call fails, retries wait for the next event. A demo only; not on the design agenda (follow-ups, "Left after the final review's fix wave").
