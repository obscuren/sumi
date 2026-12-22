# Sumi naming inventory

Every name a program, a C or Rust programmer, or a user of the system meets, from the kernel upwards, so
the owner can decide which to keep and which to rename. Made 2026-12-10 from `main` at `72f71ed`
(phase 7.7 up to Task 6). Nothing here is decided yet: it is a list to go through.

**How to use it.** Each table has a **Verdict** column: leave it empty to keep a name, or write `→ new_name`
or `?` (talk about it). Section 0 lists the questions that decide many names at once; answering those
first saves going row by row.

**Origin** says where a name came from, not who chose it:

| Tag | Meaning |
|---|---|
| ★ | **Decided by the owner** (`docs/names.md`, or a spec that records the decision). Everything else was chosen by a design session or a builder. |
| Zircon | Same or nearly the same as Fuchsia's kernel (vmo, port, job, futex, channel, …) |
| Unix / Linux / POSIX | Unix tradition, or Linux specifically |
| Plan 9 | Plan 9 (bind, ctl, per-process namespaces) |
| Rust | Rust convention (`OwnedFd`-style, `*Ext` traits, `yield_now`) |
| Sumi | Coined for Sumi |

**The hierarchy**, bottom to top:

1. [Kernel system calls](#1-kernel-system-calls-sumi-abi) — `sumi-abi`
2. [The no_std runtime](#2-the-no_std-runtime-sumi-sys-sumi-rt) — `sumi-sys`, `sumi-rt` (and the service-internal crates)
3. [Service protocols](#3-service-protocols-sumi-proto) — `sumi-proto`, the messages sent to services
4. [Namespace, start-up names and configuration](#4-namespace-start-up-names-and-configuration) — paths, handle names, config files, kernel options
5. [Rust `std` on Sumi](#5-rust-std-on-sumi-stdossumi) — `std::os::sumi`
6. [The C side](#6-the-c-side-sumi-posix-and-musl) — `sumi-posix`, musl, headers
7. [Programs and commands](#7-programs-and-commands) — what is in `/boot/bin`, `/sys/bin`, `/sys/lib`

---

## 0. Questions that decide many names at once

Answer these first; most rows below then follow.

1. **One vocabulary or three?** The kernel speaks Zircon (`vmo`, `port`, `job`, `channel`, `futex`, `wait_async`,
   rights `DUPLICATE`/`TRANSFER`), the file and namespace helpers speak Unix (`open`, `read`, `stat`, `read_dir`,
   `mkdir`, `unlink`), the namespace speaks Plan 9 (`bind`, `ctl`, `ns`), and much is coined (`stamp`, `app`,
   `quota`, `give back`, `fill on touch`, `borrow`). Keep the mix (each word where it is best known), or pick one
   house vocabulary?
2. **Abbreviations.** `vmo`, `vm`, `ns`, `nsd`, `fd`, `tty`, `ctl`, `irq`, `ioport`, `mmio`, `dma`, `kbd`, `blk`,
   `rtc`, `bdf`, `msix`, `fs_base` sit beside spelled-out words (`framebuffer`, `hardware_authority`). `ns` means
   *namespace* in some places and *nanoseconds* in others (`deadline_ns`, `REQUEST_NS`). Keep short Unix-style
   names, or spell out?
3. **`object_verb` or `verb_object`?** System calls are all `object_verb` (`vmo_create`, `channel_read`,
   `job_kill`), but the runtime has `spawn_thread`, `map_anywhere`, `give_back_below`, `get_vmo`, `open_wait`.
4. **"Ended" or "exited"?** `exit`, `thread_exit`, `STATUS_EXITED`, `SIG_EXITED` beside `Ended`, `ended`,
   `after_exit`, `Hooks::ended`, and in docs "ends".
5. **Start-up: "bootstrap" or "startup"?** `Bootstrap`/`bootstrap()` is the handles plus message a program gets;
   `Startup` is the args/env/cwd part; `split_bootstrap` splits them; `std` calls it all `startup`.
6. **Authority, source, grant, token.** Handles that give power are called `hardware_authority`,
   `identity_authority`, `debug_authority`, `log_source`, a `Grant` (config), a grant (from `privd`), a suspend
   token. One word, or keep the distinctions?
7. **Console, terminal, screen, session, job.** `dispd` has *screens*, `consoled` serves a *console* whose
   protocol is `term` and whose Rust API is `terminal::Terminal`; a login is a *session* with *sub-sessions*; a
   console *job* (pipeline) is a different thing from a kernel *job* (resource container) and from the `job`
   start-up handle.
8. **`MAX` before or after?** `MSG_MAX_BYTES`, `MAX_RECTS`, `MAX_KEEP` beside `ARGS_MAX`, `PATH_MAX`,
   `NAME_LEN_MAX`, and `MAX_RESTARTS_MAX` (both).
9. **The `d` suffix.** Services end in `d` (`dispd`, `nsd`, `devd`, …), but `init`, `supervisor`, `echo` and `cores`
   are services too. `devd` and `devctl` are one word in two forms. The 2026-12-07 rule (★) says services get
   descriptive names; it does not say whether all must end in `d`.
10. **Top-level folders.** `/sys` here means the read-only system image (on Linux it is kernel state). Config
    lives in `/boot/etc` and `/sys/etc`; there is no `/etc`. `/svc` (anyone) and `/admin` (narrow views) split
    services, nested unevenly (`/admin/devices` but `/admin/accounts/admin`). The 7.7 spec (★) chose `/sys/bin`,
    `/sys/lib`, `/sys/include` and `/bin`, "may change later".
11. **Protocol message names.** Ordinals are `SCREAMING` and types `CamelCase`, mostly matching
    (`PRESENTED` / `Presented`) but not always (`GROUP` / `GetGroup`, `RUN_AS_ROOT` / action `run-as-root`). Requests
    mix verbs (`Open`, `Attach`, `Verify`) and nouns (`Me`, `Echo`, `Grant`, `Time`); events are states (`Shown`,
    `Front`, `Back`, `Lost`), and `Front`/`Back` read like commands.
12. **Test programs in `/bin`.** In login-boot images `/sys/bin` (= `/bin`) holds `stdfs`, `filler`, `fakelogin`,
    `ttytest`, `chello`, … beside the real tools (since 2026-12-14 the shipped image holds no test or example
    program: `chello` is the login boot's, `devdemo` and `cores` the services boot's). Test names have no common style
    (`*_rules`, `*test`, `fake*`, `*_child`, `crashy`).

---

## 1. Kernel system calls (`sumi-abi`)

`crates/sumi-abi/src/lib.rs`. Each `SYS_x` is called as `x(...)`; the numbers are fixed by tests
(`*_numbers_are_stable`), the names are not. Numbers 10–13 are unused (old wait sets).
Concepts the owner chose (★): Zircon-style handles with rights, jobs, a kernel stream object for pipes, job
suspend with tokens. No exact system call name was chosen by the owner.

### 1.1 Handles

| Name | What | Origin | Verdict |
|---|---|---|---|
| `handle_close` (4) | Remove a handle from the table | Zircon | |
| `handle_duplicate` (5) | New handle to the same object, equal or fewer rights | Zircon | |
| `Handle` | 64-bit slot + generation naming an object | Zircon (★ concept) | |
| `HANDLE_TABLE_MAX` | 4096 handles a process | Sumi | |

### 1.2 Rights (`rights::`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `READ`, `WRITE` | Read or write the object | Zircon | |
| `MAP`, `EXECUTE` | Map it; map it executable | Zircon | |
| `DUPLICATE`, `TRANSFER` | May copy the handle; may send it | Zircon | |
| `WAIT` | May wait on its signals | Zircon | |
| `INSPECT` | May read its status (and a process's memory) | Zircon | |
| `MANAGE` | May kill or control | Sumi | |
| `SPAWN`, `SPAWN_AS` | May start processes in a job; as another user | Sumi | |
| `HARDWARE` | May make hardware objects | Sumi | |
| `APP` | May start a new app | Sumi | |
| `SET_CLOCK` | May set the wall clock (only on the clock authority) | Sumi | |
| `ALL` | Every right | Rust | |
| `*_RIGHTS` (`JOB_RIGHTS`, `APP_JOB_RIGHTS`, `PORT_RIGHTS`, `VMO_SLICE_RIGHTS`, `SYSIMAGE_RIGHTS`, …) | The rights each new handle kind gets | Sumi | |

### 1.3 Channels and messages

| Name | What | Origin | Verdict |
|---|---|---|---|
| `channel_create` / `_write` / `_read` (6–8) | Message channel pair; send; receive | Zircon | |
| `MSG_MAX_BYTES`, `MSG_MAX_HANDLES`, `CHANNEL_QUEUE_MAX` | 64 KiB, 16 handles, 64 queued | Sumi | |
| `MsgInfo` {`stamp`, `bytes`, `handles`} | What the kernel tells the reader | Sumi | |
| `Stamp` {`pid`, `app`, `uid`, `gid`, `ngroups`, `groups`} | Unforgeable sender identity | Sumi | |
| `MAX_GROUPS` | 16 supplementary groups | Unix | |

### 1.4 Streams (pipes)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `stream_create` / `_write` / `_read` (66–68) | Byte-stream pair | Sumi (★ concept; Zircon calls it *socket*) | |
| `STREAM_CAPACITY` | 64 KiB ring | Sumi | |

### 1.5 Memory objects (`vmo`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `vmo_create` (14) | Zeroed memory object | Zircon | |
| `vmo_create_charged` (58) | …charged to a quota | Sumi | |
| `vmo_create_on_touch` (71) | …whose pages appear on first touch | Sumi | |
| `vmo_write` / `vmo_read` (15–16) | Copy bytes in / out | Zircon | |
| `vmo_map` / `vmo_unmap` (17–18) | Map into / out of the address space | Zircon (Zircon: `vmar_map`) | |
| `vmo_map_range` (74) | Map part of an object, optionally replacing | Sumi | |
| `vmo_slice` (73) | Read-only object over part of another | Sumi (Zircon: `vmo_create_child`) | |

### 1.6 Address space (`vm`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `vm_unmap` (75) | Unmap any page range | Sumi | |
| `vm_protect` (76) | Change a range's protection | Unix (`mprotect`) | |
| `vm_give_back` (72) | Hand touched pages of a fill-on-touch object back | Sumi | |
| `MAP_WRITE`, `MAP_EXEC`, `MAP_REPLACE` | Map flags | Unix | |
| `set_fs_base` (33) | Set the thread-local base register | Linux (`arch_prctl`) | |
| `layout::` `STACK_DEFAULT` (8 MiB), `STACK_MIN`, `STACK_MAX`, `HEAP_BASE`, `VM_BASE`, `IMAGE_BASE`, `INTERP_BASE`, `EXEC_START`, `RT_THREADS`, `STD_THREADS`, `OLD_FIXED`, `INTERP_PATH`, … | Where things go in a process | Sumi / ELF | |

### 1.7 Processes

| Name | What | Origin | Verdict |
|---|---|---|---|
| `spawn` (19) | Start a process from an ELF object with named handles | Unix (`posix_spawn`) | |
| `SpawnArgs` {`job`, `elf_vmo`, `handles`, `names`, `identity`, `name`, `out_process`, `startup`, `interp_vmo`} | Its argument block | Sumi | |
| `SpawnIdentity` {`authority`, `uid`, `gid`, `groups`} | Start as another user | Sumi | |
| `exit` (2), `yield` (3) | End the process; give up the CPU | Unix | |
| `process_status` (20) / `ProcessStatus` {`state`, `code`, `vector`} | How a process stands | Sumi | |
| `STATUS_RUNNING` / `_EXITED` / `_KILLED`, `KILL_BY_MANAGE` | Its states; "killed through a handle" | Sumi | |
| `process_kill` (21) | End a process | Zircon | |
| `process_read_memory` (26) | Read another process's memory | Zircon | |
| `debug_open_process` (27) | Open any process (only with `sumi.sip=off`) | Sumi | |
| `cpu_current` (37) | Current core's number | Linux (`sched_getcpu`) | |
| `SPAWN_NAME_MAX`, `SPAWN_MAX_HANDLES`, `process_name_ok` | Limits; name check | Sumi | |

### 1.8 Threads

| Name | What | Origin | Verdict |
|---|---|---|---|
| `thread_create` / `_exit` / `_self` (28–30) | Start; end the caller; handle to self | Zircon | |
| `thread_status` (31) | A thread's state | Sumi | |
| `thread_set_priority` (32), `PRIORITY_MIN`/`_DEFAULT`/`_MAX` (0/16/31) | Priority 0–31 | Zircon | |

### 1.9 Jobs, apps and quotas

| Name | What | Origin | Verdict |
|---|---|---|---|
| `job_create` (22) / `JobLimits` {`kernel_bytes`, `frames`, `processes`, `threads`, `max_priority`, `reserve_kernel_bytes`, `reserve_frames`} | Child job with caps and reserves | Zircon (★ concept) | |
| `JOB_NEW_APP` | `job_create` flag: the job is a new app | Sumi | |
| `job_list` / `job_kill` / `job_open_process` (23–25) | List pids; kill all; open a process by pid | Zircon / Sumi | |
| `job_usage` / `job_info` (59–60) | What it uses; its caps | Sumi | |
| `job_suspend` (69) | Suspend; returns a resume token | Sumi (★ concept) | |
| `quota_create` / `quota_used` (56–57) | A page budget inside a job | Sumi | |
| `JOB_DEPTH_MAX`, `JOB_KERNEL_BYTES_MIN`, `KERNEL_BYTES_PER_HANDLE_MAX` | Limits | Sumi | |

### 1.10 Waiting, ports, futex, timers, clock

| Name | What | Origin | Verdict |
|---|---|---|---|
| `wait_one` (9) | Block until a signal or deadline | Zircon (`object_wait_one`) | |
| `port_create` / `port_wait` / `port_queue` (38–40) | Packet queue | Zircon | |
| `wait_async` (41) | Ask a port for a packet when a signal rises | Zircon | |
| `Packet` {`key`, `kind`, `data`}, `PACKET_SIGNAL`, `PACKET_USER` | A port packet | Zircon | |
| `SIG_READABLE`, `SIG_WRITABLE`, `SIG_PEER_CLOSED`, `SIG_SIGNALED` | Signals | Zircon | |
| `SIG_EXITED` | Process or thread ended | Sumi (Zircon: `TERMINATED`) | |
| `WAIT_FOREVER` | A deadline that never comes | Sumi | |
| `futex_wait` / `futex_wake` (34–35) | Sleep on / wake a word | Linux / Zircon | |
| `timer_create` / `_set` / `_cancel` (42–44) | Timer object | Zircon | |
| `clock_get` (36) | Nanoseconds since boot | Zircon | |
| `wall_clock_get` (84) | Nanoseconds since 1970 (UTC); 0 without a date; `ShouldWait` until the clock is set. No handle needed | Sumi | |
| `wall_clock_set` (85) | Set the wall clock, or say there is no date (0); needs the clock authority with `SET_CLOCK` | Sumi | |
| `HANDLE_KIND_CLOCK_AUTHORITY` (23), `CLOCK_AUTHORITY_RIGHTS` | The clock authority's handle kind; its rights: `SET_CLOCK`, `DUPLICATE`, `TRANSFER` | Sumi | |

### 1.11 Hardware

| Name | What | Origin | Verdict |
|---|---|---|---|
| `irq_create` / `irq_ack` (45–46), `IRQ_ISA`, `IRQ_MSI` | Interrupt object | Zircon | |
| `ioport_create` / `_read` / `_write` (47–49) | I/O port range | Sumi | |
| `mmio_create` (50) | Object over device memory | Sumi | |
| `pci_config_read` / `_write` (51–52) | PCI configuration | Sumi | |
| `dma_create` / `dma_pin` / `dma_unpin` (53–55) | DMA for one device | Sumi (Zircon: `bti`) | |
| `MsiInfo` | MSI address and data | Sumi | |

### 1.12 Screen, log, random, debug

| Name | What | Origin | Verdict |
|---|---|---|---|
| `framebuffer_claim` (61) / `FramebufferInfo` | Take the screen | Sumi | |
| `log_write` / `log_reader_create` / `log_read` / `log_panic_report` (62–65) | System log | Sumi | |
| `LOG_DEBUG`, `LOG_INFO`, `LOG_WARN`, `LOG_ERROR`, `LOG_OK` | Levels | Unix (syslog) + Sumi (`OK`) | |
| `LogRecord`, `LogRecordView` | A record; parsed | Sumi | |
| `random_get` (70) | Random bytes, at most 256 | Linux (`getrandom`) | |
| `debug_write` (1) | Text to the debug log | Zircon | |

### 1.13 Errors (`Error`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `BadSyscall`, `BadHandle`, `AccessDenied`, `NoMemory`, `ShouldWait`, `PeerClosed`, `TimedOut`, `WrongType` | | Zircon | |
| `Fault`, `Invalid`, `Busy` | | Unix (`EFAULT`, `EINVAL`, `EBUSY`) | |
| `ValueChanged` | Futex word differed | Sumi | |

---

## 2. The no_std runtime (`sumi-sys`, `sumi-rt`)

What drivers, services and the boot core are written against. `sumi_rt` re-exports all of `sumi_sys`, so every
name exists at two paths. Most `sumi-sys` functions also have a `_raw` form returning the kernel's number.

### 2.1 `sumi_sys`: one wrapper a system call

The wrappers carry the system call's name (section 1): `channel_read`, `vmo_map`, `job_create`, … These differ:

| Name | What | Origin | Verdict |
|---|---|---|---|
| `check` | Raw result → `Result` | Rust | |
| `channel_read_blocking` | Read, waiting to a deadline | Sumi | |
| `deadline_after` | Absolute deadline from a duration | Sumi | |
| `own_pid` | The caller's pid | Unix | |
| `yield_now` | (system call `yield`) | Rust | |
| `debug_format` | Formatted debug write | Sumi | |
| `ThreadHandle` (`handle`, `join`) | A started thread | Rust | |

### 2.2 `sumi_rt`: the runtime

| Name | What | Origin | Verdict |
|---|---|---|---|
| `wall_clock_wait` | The wall clock once it is set, or none at the deadline | Sumi | |
| `wall_clock_missing` | Why there is no wall clock, for a log line | Sumi | |
| `_start` | Entry point | Unix | |
| `Bootstrap`, `bootstrap()`, `Bootstrap::take(name)`, `Bootstrap::startup()` | Named start-up handles and the start-up message | Sumi | |
| `Startup`, `split_bootstrap` | Args, env, cwd, terminal marks | Sumi | |
| `call` | Request and wait for its reply | Zircon (`channel_call`) | |
| `spawn_thread` | Thread on a new guarded stack (wraps `thread_create`) | Sumi | |
| `touch_stack`, `stack::give_back_below` | Pre-charge stack; hand unused stack back | Sumi | |
| `protect_relro_or_exit` | Make relocated data read-only | ELF | |
| `sync::Mutex`, `MutexGuard` | Lock | Rust | |
| `vm::map_anywhere`, `vm::unmap`, `vm::unmap_range`, `vm::reserve`, `vm::release` | Address-space helpers | Sumi | |
| `heap::HEAP_CHUNK` | Heap growth step | Sumi | |
| `log::Records` | Iterate log records | Sumi | |

#### `sumi_rt::ns` and `sumi_rt::file`: namespace and file clients

| Name | What | Origin | Verdict |
|---|---|---|---|
| `ns::root` | The process's namespace connection | Plan 9 | |
| `ns::open`, `ns::open_wait` | Open a path; retry until it appears | Unix | |
| `ns::derive` | Make a narrower view | Sumi | |
| `ns::bind`, `ns::unbind`, `ns::bind_scope` | Mount at a path; remove; narrow the scope | Plan 9 | |
| `ns::read_dir` | List a folder | Unix | |
| `file::stat`, `file::stat_full`, `file::read`, `file::read_all` | File attributes and reads | Unix / Rust | |
| `file::get_vmo`, `file::get_slice` | A file as a memory object; as a shared slice | Zircon / Sumi | |
| `file::answer_get_vmo`, `file::service_id` | Server-side helpers | Sumi | |

#### `sumi_rt::serve`: writing a service

| Name | What | Origin | Verdict |
|---|---|---|---|
| `Server` (`run`, `dispatch`, `adopt`, `send_event`, `send_reply`, …) | The serving loop | Sumi | |
| `Handler` (`open`, `request`, `closed`) | A service's callbacks | Sumi | |
| `OpenRequest` {`from`, `conn`, `path`, `flags`, `on_behalf_of`}, `Reply` | An open; a reply | Sumi | |
| `on_open`, `KEY_BASE` | Answer an open; first port key | Zircon / Sumi | |
| `Admission`, `trusted`, `is_trusted_node`, `serve_failure`, `PerApp`, `CONNECTIONS_PER_APP` | Who may connect | Sumi | |

#### `sumi_rt::supervise`, `sumi_rt::driver`, `sumi_rt::privilege`

| Name | What | Origin | Verdict |
|---|---|---|---|
| `supervise::Ctx`, `Children`, `Running`, `Hooks`, `NoHooks`, `Outcome` {`Continue`, `Escalate`}, `start_child`, `stop`, `after_exit`, `ended`, `StartError`, `StatusName`, `How`, `sleep` | Supervisor building blocks | Sumi | |
| `driver::take_device`, `DeviceHandles`, `IoPorts`, `Irq`, `Dma`, `Mmio`, `VirtioCommon`, `InputServer`, `raise_priority`, `holds_no_namespace` | Driver building blocks | Sumi | |
| `privilege::request`, `privilege::restart`, `privilege::PATH` | Ask `privd` for a grant | Sumi | |

### 2.3 Service-internal crates (low priority: only services use them)

`sumi-supervise` (`Supervisor`, `Policy`, `ChildSpec`, `ChildState`, `Action`, `Ended`, `BusyRetry`,
`EXIT_ESCALATE`), `sumi-ns` (`Namespace`, `ViewId`, `NodeId`, `MountId`, `ConnId`, `NsError`, `Resolved`,
`Account`, `Budget`, `Deposits`, `Effect`, `State`, budget constants), `sumi-config` (`Config`, `Node`, `Kind`,
`Restart`, `Grant`, `Match`, `Amount`, `Limits`, `ConfigError`, `console::Settings`, `Timezone`, `CrashKey`).
Their names matter only to whoever reads the services' code. Note that `Kind` exists three times (config node
kind, namespace node kind, wire node kind) and `parse` twice with different shapes.

**Verdict for all of 2.3:** 

---

## 3. Service protocols (`sumi-proto`)

Every message is a 16-byte `Header` {`txid`, `ordinal`, `status`, `flags`} plus a body: Zircon's FIDL style.
Each module is one protocol; ordinals are numbered in blocks per protocol.

### 3.1 Shared: status codes and framing (every service)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `Header`, `txid`, `ordinal` | Framing; reply matching; message id | Zircon | |
| `Status`, `OK` | Result code | Zircon | |
| `NOT_FOUND`, `UNSUPPORTED`, `UNAVAILABLE` | | Zircon | |
| `NOT_DIR`, `IO`, `BUSY`, `NO_SPACE`, `EXISTS`, `NOT_EMPTY` | | Unix | |
| `BAD_PATH`, `BAD_MESSAGE`, `CANCELLED` | | Sumi | |
| (the kernel's errors, e.g. `AccessDenied`, also travel as statuses, in CamelCase) | | | |
| `kind::DIR`, `FILE`, `SERVICE`, `REMOTE` | Node kinds | Sumi | |
| `PATH_MAX`, `NAME_MAX`, `MODE_BITS` | Limits | Unix | |
| `path::check`, `join_normalised` | Path rules (no `.`/`..`) | Sumi | |

### 3.2 `dir`: directories (spoken by `nsd` and every file service)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `OPEN` / `Open` {`flags`, `path`, `on_behalf_of`} | Open a path | Zircon | |
| `ON_OPEN` / `OnOpen` {`status`, `kind`} | An open's result (event) | Zircon | |
| `READ_DIR` / `ReadDir`, `ReadDirReply`, `Entry` | List a folder | Unix | |
| `DERIVE` / `Derive` {`keep`, `add`} | Narrower view | Sumi | |
| `BIND` / `UNBIND` / `BIND_SCOPE` | Mount; unmount; narrow the scope | Plan 9 | |
| `MKDIR`, `UNLINK`, `RENAME`, `SET_MODE` | Folder and file changes | Unix | |
| Open flags `NODE`, `WRITE`, `CREATE`, `EXCLUSIVE`, `TRUNCATE`, `DIRECTORY` | | Zircon (`NODE`) / Unix | |
| `on_behalf_of` | Client identity `nsd` passes to a mount | Sumi | |

### 3.3 `file`: files (`ramfsd`, `sysfsd`, `/boot`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `STAT` / `StatReply` {`size`, `kind`, `uid`, `gid`, `mode`, `mtime_ns`, `file_id`, `service_id`} | Attributes | Unix | |
| `READ`, `WRITE`, `SET_SIZE`, `SYNC` | | Unix | |
| `GET_VMO` | The file as a memory object | Zircon | |
| `GET_SLICE` | Shared read-only slice (system image) | Sumi | |

### 3.4 `startup` and `ctl`: what a program gets from its starter

| Name | What | Origin | Verdict |
|---|---|---|---|
| `Startup` {`args`, `env`, `cwd`, `terminal`} | The start-up message | Unix | |
| `TERMINAL_STREAMS`, `child_terminal` | Which `fd:i` are the console's | Sumi | |
| `HANDLES_INTERRUPTS` / `INTERRUPT` (on `ctl`) | "I handle Ctrl+C" / "Ctrl+C happened" | Sumi / Unix | |

### 3.5 `screen`: the display (`dispd`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `ATTACH` / `Attach`, `Attached` {…, `ticket`} | A program takes a screen; gets a ticket | Sumi | |
| `DAMAGE` / `Damage`, `Rect`; `SHOWN` | "I drew these"; "copied, draw again" | Sumi | |
| `FRONT`, `BACK` | The screen is now in front / behind | Sumi | |
| `INPUT` / `Input`, `ScreenInput` {`time_ns`, `kind`, `code`, `value`, `mods`} | Keys and mouse | Sumi | |
| `UNSEEN` | Unseen output count (log screen) | Sumi | |
| `BORROW` / `Borrow` {`width`, `height`, `format`, `aspect`}, `Borrowed` | Take the whole screen | Sumi | |
| `PRESENT` / `Present`, `PRESENTED`, `LOST`, `REGAINED`, `TAKE_BACK` | Show a buffer; events | Sumi | |
| `SET_PALETTE` | 256 colours for 8-bit borrows | Sumi | |
| `SET_MARK` / `SET_USER`, `MARK_NONE` / `MARK_LOGIN` / `MARK_ADMIN` | `logind` marks a screen (`■ login`) | Sumi | |
| `PROMPT` / `Prompt`, `PromptReply`, `ANSWER_CANCELLED` / `ANSWER_PASSWORD` | The admin password box | Sumi | |
| `FORMAT_32`, `FORMAT_8`, `ASPECT_SQUARE`, `ASPECT_4_3` | Borrow options | Sumi | |
| `Ticket`, `LOG_SCREEN` (12), `mods::SHIFT` / `CTRL` / `ALT` / `SUPER` | | Sumi / Unix | |

### 3.6 `term`: the console (`consoled`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `OPEN_JOB` / `JobOpened` | Start a console job (pipeline): stdin, stdout, stderr, job connection | Unix (job control) | |
| `SET_FOREGROUND` | Which job gets keys | Unix | |
| `GET_SIZE` / `Size` {`cols`, `rows`, `width`, `height`}, `RESIZED` | Terminal size | Unix | |
| `EVENT` / `Event`, `EVENT_INTERRUPT` / `_SUSPEND` / `_QUIT` | Ctrl+C, Ctrl+Z, Ctrl+\ | Unix | |
| `SET_MODES` / `GET_MODES`, `Modes` {`canonical`, `echo`, `keys_as_events`, `map_newline`}, `COOKED`, `RAW` | Terminal modes | Unix / Sumi | |
| `OPEN_INPUT` | Raw key stream | Sumi | |
| `BORROW` | Borrow the screen through the terminal | Sumi | |
| `CONNECT_JOB`, `CONNECT_AGAIN` | Another connection to a job | Sumi | |
| `OPEN_SUBSESSION` | A shell inside a shell | Sumi | |
| `ATTACH_CONSOLE`, `RETICKET` | Console ↔ `logind` hand-over | Sumi | |

### 3.7 `accounts` (`accountd`), `privilege` (`privd`), `sessions` (`logind`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `LOOKUP_NAME`, `LOOKUP_UID`, `GROUPS_OF` | Find users and their groups | Unix | |
| `GROUP` / `GetGroup`, `GroupKey`, `GroupReply` | Find a group (ordinal and type differ) | Unix | |
| `ME` | Who am I | Sumi | |
| `User` {`name`, `uid`, `gid`, `full_name`, `home`, `shell`} | A user | Unix | |
| `VERIFY` / `VerifyReply`, `CHANGE_OWN` | Check a password; change your own | Sumi | |
| `ADD_USER`, `REMOVE_USER`, `SET_GROUPS`, `SET_PASSWORD` | Admin | Unix | |
| `REQUEST` / `Request` {`action`, `target`} | Ask `privd` for a one-use grant | Sumi | |
| `RUN_AS_ROOT` / `RunAsRoot` {`path`, `startup`} | `sudo` | Unix | |
| actions `devices.restart`, `accounts.change`, `run-as-root` | Policy action names | Sumi | |
| `SESSION_OF` / `SessionReply` {`console`, `ticket`, `uid`, `session`} | Which session an app is | Sumi | |

### 3.8 Devices and drivers (`devd`, the drivers)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `devices::LIST` / `DriverEntry` {`name`, `device`, `state`, `restarts`, `pid`} | List drivers | Sumi | |
| `devices::RESTART`, `GRANT`, `ACTION_RESTART`; states `RUNNING`, `RESTARTING`, `GAVE_UP` | Restart; delegate one restart | Sumi | |
| `device::DEVICE_INFO` / `DeviceInfo`, `Bus::Pci{bdf,…}` / `Isa`, `Bar`, `BarKind`, `Msix` | What `devd` tells a driver | Linux / PCI | |
| `input::EVENTS` / `InputEvent`, kinds `KEY`, `REL`, `BUTTON` | Keyboard and mouse events | Linux (`EV_KEY`, `EV_REL`) | |
| `block::GET_INFO`, `ATTACH_VMO`, `DETACH_VMO`, `READ`, `WRITE`, `FLUSH`, `Io` | Disk | Zircon / Unix | |
| `rtc::GET_TIME` / `Time` {`unix_seconds`, `nanos`} | The hardware clock's time; `clockd` asks for it at start | Unix | |

### 3.9 Log, echo, test

| Name | What | Origin | Verdict |
|---|---|---|---|
| `log::READ` / `Read` {`from_seq`, `max_bytes`}, `PANIC_REPORT` | Read the log; last panic | Linux (`dmesg`) / Sumi | |
| `echo::ECHO` / `Echo` | The echo service | Unix | |
| `keeper::KEEP`, `HOW_MUCH` | Test service only | Sumi | |

---

## 4. Namespace, start-up names and configuration

### 4.1 The namespace tree

Each process sees only its own view. Who serves what:

```text
/                    nsd: the process's own view
├── boot/            the ramdisk, read-only
│   ├── bin/         the start-up programs (init, nsd, devd, dispd, consoled, drivers, …)
│   └── etc/         services.conf, drivers.conf, console.conf, policy.conf, passwd, group
├── svc/             services anyone may reach
│   ├── accounts     accountd: look-ups, change your own password
│   ├── devices      devd: list drivers
│   ├── display      dispd: screens
│   ├── log          the log screen (consoled log): the system log
│   ├── privilege    privd: one-use grants, sudo
│   └── echo         echo
├── admin/           control connections, only in chosen views
│   ├── accounts/verify   accountd: check a password (logind, privd)
│   ├── accounts/admin    accountd: add users, set passwords (privd)
│   ├── devices           devd: restart, grant (privd)
│   ├── display/marks     dispd: set a screen's mark (logind)
│   ├── display/prompt    dispd: the admin box (privd)
│   ├── login             logind: consoles hand sessions over
│   └── sessions          logind: which session is an app (privd)
├── dev/             published by drivers
│   ├── kbd0, mouse0      i8042 (read only by dispd)
│   ├── rtc0              rtc (read only by clockd)
│   └── blk0              virtio-blk
├── sys/             sysfsd: the read-only system image          ★ /sys/bin, /sys/lib, /sys/include (7.7)
│   ├── bin/         Fude, the tools (and test programs)
│   ├── lib/         libc.so, ld-musl-x86_64.so.1, crt files
│   ├── include/     C headers
│   ├── etc/         image, ld-musl-x86_64.path
│   └── share/       fude/completions/, doom/
├── bin/             sysfsd: the same folder as /sys/bin         ★ (7.7)
├── tmp/             ramfsd, mode 1777
└── home/            ramfsd, /home/<name> mode 0700
```

| Name | What | Origin | Verdict |
|---|---|---|---|
| `/boot` | The ramdisk | Linux | |
| `/svc` | Services | Zircon | |
| `/admin` | Privileged control connections | Sumi | |
| `/dev`, `kbd0`, `mouse0`, `rtc0`, `blk0` | Devices | Linux | |
| `/sys` | The system image (Linux: kernel state) | ★ (7.7) | |
| `/bin` | View of `/sys/bin` | ★ (7.7) | |
| `/tmp`, `/home` | RAM files | Unix | |
| node names in `publish`: `admin:`, `verify:`, `marks:`, `prompt:`, `sessions:`, `sys:`, `bin:`, `tmp:`, `home:`, `kbd:`, `mouse:`, `rtc:`, `blk:` | A service's extra nodes | Sumi | |
| `outgoing` | A service's own mount channel | Zircon | |

### 4.2 Start-up handle names (`take("…")`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `fd:0`, `fd:1`, `fd:2`, `fd:N` | stdin, stdout, stderr, redirections | ★ (consoles spec §11.2) | |
| `tty` | Connection to the console | ★ | |
| `ctl` | Control channel to the starter | ★ | |
| `job` | Job handle, for programs that start programs | ★ | |
| `ns` | Namespace root | ★ | |
| `tty:job` | `std`'s own job connection | Sumi | |
| `fd:N:file` | A stream that is a file | Sumi | |
| `ns_bind` | Bind scope (supervisors, `devd`) | Sumi | |
| `debug_log` | Log sink (system services) | Zircon | |
| `outgoing` | Service's mount channel | Zircon | |
| `clock_authority` | The right to set the wall clock (`init`, `clockd`) | Sumi | |
| `name` | Supervisor's node name | Sumi | |
| `device` | A driver's device description | Sumi | |
| `root_job`, `initrd` (init); `boot`, `admin` (nsd) | Boot-only handles | Sumi | |
| `private:hashes` | accountd's hash file (retired in KuraFS 6M-2: no boot module holds it, and no node takes it) | Sumi | |
| `sysimage` (handle) / `system_image` (grant) | The same object, two names | Sumi | |

### 4.3 Configuration files

| Name | What | Origin | Verdict |
|---|---|---|---|
| `services.conf`: sections `[service]`, `[supervisor]`, `[driver]`; keys `parent`, `program`, `args`, `restart` (`always`/`on-crash`/`never`), `max_restarts`, `window_s`, `ns`, `ns_optional` (paths of `ns` a node starts without if they are not there), `bind`, `publish`, `grants`, `limits` | What `init` starts | Sumi / systemd | |
| grants `job`, `app`, `hardware_authority`, `identity_authority`, `clock_authority` (`clockd` only), `log_source`, `framebuffer`, `private`, `system_image` | Extra handles a node gets | Sumi | |
| `drivers.conf`: `match = isa:NAME` / `pci:VVVV:DDDD` | What `devd` starts | Linux | |
| `policy.conf`: `ACTION group= user= password=yes remember=5m` | Who may do what (`privd`) | Sumi | |
| `console.conf`: `hostname`, `keyboard`, `timezone`, `scrollback`, `dialog_row`, `test_log_frames`, `test_crash_key` | Console settings | Sumi | |
| `passwd` `name:uid:gid:full name:home:shell`; `group` `name:gid:members` | Accounts | Unix | |
| `conf/accounts.local` `name:uid:gid:full name:shell:groups:password` | Host-side account source (field order differs from `passwd`) | Sumi | |

### 4.4 Kernel command line

| Name | What | Origin | Verdict |
|---|---|---|---|
| `sumi.sip=off` | Turn off system integrity protection (debug authority) | macOS (SIP) | |
| `sumi.panic=halt` / `reboot:N` | What a panic does | Sumi | |
| `sumi.panic_keep=<addr>` | Page that keeps the panic report | Sumi | |
| `ktest=…`, `sumi.panic_test_wait`, `sumi.test_ap_*` | Tests only | Sumi | |

---

## 5. Rust `std` on Sumi (`std::os::sumi`)

`third_party/rust-std-sumi/files/std/src/os/sumi/`. Target `x86_64-unknown-sumi`; all of it behind the feature
gate `sumi_ext`. Everything outside `std::os::sumi` is ordinary Rust `std`.

| Name | What | Origin | Verdict |
|---|---|---|---|
| `std::os::sumi`, `prelude`, feature `sumi_ext`, target `x86_64-unknown-sumi` | | Rust | |
| `ffi::OsStrExt`, `OsStringExt` | Bytes of OS strings | Unix | |
| `fs::PermissionsExt` (`mode`, `set_mode`, `from_mode`), `MetadataExt` (`uid`, `gid`, `mode`), `DirBuilderExt::mode` | Unix permissions | Unix | |
| `fs::MetadataExt::mtime_ns` | Modified time in ns | Sumi | |
| `handle::RawHandle`, `OwnedHandle`, `AsRawHandle`, `FromRawHandle`, `IntoRawHandle` | Handles like `RawFd`/`OwnedFd` | Rust | |
| `process::CommandExt::handle(name, h)` | Give a child a named handle | Sumi | |
| `CommandExt::job(h)` | Start the child in another job | Zircon | |
| `CommandExt::identity(authority, uid, gid, groups)` | Start the child as another user | Sumi | |
| `CommandExt::terminal(marks)` | Which streams are the console's | Sumi | |
| `ChildExt::ctl`, `ChildExt::process`, `ChildExt::into_handles` | The child's handles | Sumi | |
| `startup::take(name)`, `startup::names()`, `startup::terminal_marks()` | Start-up handles | Sumi | |
| `ns::open(path, flags)`, `ns::fresh_root()` | Namespace | Sumi | |
| `log::write(level, text)` | System log | Sumi | |
| `interrupt::on_interrupt(f)` | Run `f` on Ctrl+C | Sumi | |
| `thread::stack_bounds()` | This thread's stack | Sumi | |
| `terminal::Terminal` (`size`, `modes`, `set_modes`, `read_input`, `wait`, `next_event`, `connect_again`, `open_subsession`, `from_handles`) | The console | Sumi | |
| `terminal::current()`, `set_current()` | The process's terminal | Sumi | |
| `terminal::Modes` {`canonical`, `echo`, `keys_as_events`, `map_newline`}, `COOKED`, `RAW` | Modes | Unix / Sumi | |
| `terminal::Size` {`cols`, `rows`, `width`, `height`}, `Event::Resized`, `Ready::{Input, Event, TimedOut}` | | Sumi | |

---

## 6. The C side (`sumi-posix` and musl)

C programs see musl's ordinary POSIX names; `sumi-posix` answers musl's Linux system calls underneath (files,
processes, `mmap`, time, termios, `isatty`, `getrandom`; signals accepted, never delivered). Sumi's own C names:

| Name | What | Origin | Verdict |
|---|---|---|---|
| `<sumi/interrupt.h>`, `sumi_interrupt_fd()` | A descriptor that reads one byte per Ctrl+C | Sumi | |
| `sumi_` prefix, `<sumi/…>` header folder | Where Sumi's own C API goes | Sumi | |
| `libc.so` (also `ld-musl-x86_64.so.1`) | musl with `sumi-posix` inside; also the run-time linker | Linux / musl | |
| `_dlstart`, `__sumi_syscall` | Internal entry points | musl / Sumi | |

---

## 7. Programs and commands

### 7.1 Boot core and services (`/boot/bin`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `init` | First process, root supervisor | ★ (was `mizu`) | |
| `supervisor` | Restarts children | ★ (was `bunchin`) | |
| `nsd` | Namespace service | ★ (was `ma`) | |
| `devd` | Device manager | ★ (was `fudebako`) | |
| `clockd` | Sets the kernel's clock from `/dev/rtc0` once at start, then ends | Sumi | |
| `dispd` | Display manager | ★ | |
| `consoled` | A console; with `log`, the F12 log screen | ★ | |
| `accountd` | Accounts | ★ | |
| `logind` | Login and sessions | ★ | |
| `privd` | Privilege | ★ | |
| `ramfsd` | `/tmp`, `/home` in RAM | ★ | |
| `sysfsd` | `/sys`, `/bin` | ★ | |
| `keyringd` | Keyring (later) | ★ | |
| `echo` | Echo service | Unix | |
| `cores` | Phase 5 multicore demo, still started | Sumi | |
| `devdemo` | Demo client of `devd`, in every boot | Sumi | |
| service instances: `logscreen`, `consoles`, `console1`…`console5`, `apps` | Names in `services.conf` | Sumi | |

### 7.2 Drivers (`/boot/bin`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `i8042` | PS/2 keyboard and mouse | Linux (chip name) | |
| `rtc` | Real-time clock | Linux | |
| `virtio-blk` | Virtio disk | Linux | |

### 7.3 Shell and tools (`/sys/bin` = `/bin`)

| Name | What | Origin | Verdict |
|---|---|---|---|
| `fude` | The shell | ★ (筆, brush) | |
| `ls` `cat` `head` `tail` `wc` `grep` `sort` `uniq` `cut` `tr` `tee` `mkdir` `rm` `cp` `mv` `touch` | File and text tools | Unix (★ "plain words, as on Unix") | |
| `env` `sleep` `id` `whoami` `uptime` `clear` `reset` | System tools | Unix (★) | |
| `passwd`, `sudo` | Through `privd` | Unix (★) | |
| `bootlog` | Kept boot log and panic report | ★ | |
| `devctl` | Driver status and restart | ★ | |
| `doom` | Local build only | — | |
| Kami, Kura, Suzuri | Windowing, file system, terminal app (not built yet) | ★ | |

### 7.4 Test and demo programs

| Where | Names | Verdict |
|---|---|---|
| `/boot/bin`, services boot | `selftest`, `nschild`, `startup_child`, `opener`, `crashy`, `alwayscrash`, `stopper`, `hog`, `keeper`, `hello-std`, `std-rules`, `std-child` | |
| `/boot/bin`, consoles boot | `screentest`, `termtest`, `rawcrash`, `borrowtest`, `warner` | |
| `/boot/bin`, login boot | `verifytest`, `checker` | |
| `/sys/bin` (= `/bin`), login boot | `stdfs`, `filler`, `sessiontest`, `fakelogin`, `fakebox`, `stacktest`, `bigstack`, `ttytest`, `chello`, `chello-static`, `cstack`, `cterm` | |
| Inside test kernels only | ~66 `testprogs` (`handle_rules`, `chan_rules`, `fault_null`, `spawner`, …) | |

---

*Sources: the four surveys behind this list read `crates/sumi-abi`, `user/sumi-sys`, `user/sumi-rt`,
`crates/sumi-{proto,ns,config,supervise}`, `third_party/rust-std-sumi`, `user-std/sumi-posix`, `xtask/src`,
`user/conf` and `docs/names.md` at `72f71ed`. Origins other than ★ are judgement from the name.*
