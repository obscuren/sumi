# Sumi Phase 7a (consoles: measurement, renames, kernel) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Measure what copying pixels costs under TCG, rename the phase 6 programs, give the kernel a bounded heap, and build every kernel object phase 7 needs (log ring and readers, the framebuffer object, the panic page, the stream object, job suspend), each with tests, so the later stages are user space only.

**Architecture:**
- **Task 1** measures copies at 1920×1200 from ring 3 with a pixel-copy crate (`sumi-blit`) that `dispd` reuses in 7c; its numbers decide copy versus direct mapping (spec §6.4).
- **Task 2** renames `mizu`, `bunchin`, `ma`, `fudebako` to `init`, `supervisor`, `nsd`, `devd` in one mechanical commit.
- **Task 3** (coordinator ruling after the hardening round's final review) replaces `linked_list_allocator` in the kernel heap with size-class slabs and a buddy allocator for large blocks, both O(1) or bounded by a small constant, behind the ticket `IrqSpinLock`.
- **Tasks 4–8** are the kernel changes of spec §19 in the order of §20: log ring with levels, unforgeable tags and log readers; the framebuffer object with handover and take-back; the panic page, `sumi.panic=`, restart paths and the kept report; the stream object; job suspend tokens. Item 6 of §19 (the start-up message) is the first task of plan 7b.
- **Task 9** closes the stage.

**Tech Stack:** Rust 1.98 stable, `x86_64-unknown-none`, QEMU q35 `-smp 4` TCG. No new crates (`sumi-blit` and `sumi-panic` are new workspace crates).

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-consoles-design.md` (binding; §24 is its decisions log). Every [decided] and [proposal] item is approved. Also read `docs/invariants.md` (each entry stands alone, names its enforcing function and test, ends in a status word) and the "Phase 7: consoles" section of `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`. The phase is split into six plans, one per independently testable stage: **7a** (this), **7b** `std` (`2026-12-08-sumi-phase7b-std.md`), **7c** consoles (`…-phase7c-consoles.md`), **7d** accounts, login and privilege (`…-phase7d-accounts.md`), **7e** Fude on Sumi and the tools (`…-phase7e-fude.md`); phase 7.5 (`…-phase7_5-doom.md`) is a separate roadmap phase. Each plan leaves `cargo xtask test` green.

## Global Constraints

These hold for every phase 7 plan (7b–7e and 7.5 say "all of 7a's Global Constraints apply" and add their own). All Global Constraints of the phase 4, 5, 6 and hardening plans still apply: MIT; x86_64 only; Limine; no ambient authority; rights only shrink; out of memory is an error, never a panic, on a user-reachable path; everything is charged to a job; SIP; ruling R12 (every struct copied to user memory comes from a zeroed byte image whose size a host layout test pins); absolute deadlines; waits never keep an object open; the lock order L6; interrupts do only constant work (S13, L7); 64-bit handle values; hard limits with a test that fills them.

- **Start:** phase 7 starts after the hardening round has merged; this branch is rebased onto `main` first. Run `git log --oneline main | head` and check that the hardening commits (`12a003b`, `f0f0690`, `4fc3cc6`, the final fix wave) are there.
- **Commands.** Host tests: `cargo test` at the root (never `cargo test --workspace`: `sumi-rt` and every user program are target-only); one crate: `cargo test -p <crate>`. From plan 7b on, also `cargo test --manifest-path user-std/Cargo.toml`, and from 7e `cd fude && cargo test`; `cargo xtask test` runs all of them. Full suite: `cargo xtask test` (about 45 s today, parallel boots, `--jobs <n>`; prints `xtask: all tests passed`). One ktest repeated: `cargo xtask ktest <name> --repeat <n>`. Never wrap `cargo xtask` in an external lock and never run two at once (it locks `target/sumi/xtask.lock` itself).
- **Toolchains** (spec §3, §15): Rust **1.98 stable** for the kernel, `sumi-rt` and the `no_std` services (`x86_64-unknown-none`); a **pinned nightly only for `std` programs** (`x86_64-unknown-sumi`, plan 7b). No new crates unless the spec names them: `alacritty_terminal` (vendored and trimmed, with its listed dependencies), brush, musl, `fontdue`, `regex`, tokio (`rt`, `sync`, `macros`, `io-util`); plus the Argon2id implementation decided in plan 7d.
- **No uid 0 gates** (invariant N10): services decide by capability; only `privd` decides by user and group; `ramfsd`'s owner/group/mode checks are the planned exception. No code compares a uid with 0.
- **Names** (spec §4, `docs/names.md`): after Task 2 the phase 6 programs are `init`, `supervisor`, `nsd`, `devd`; new services `dispd`, `consoled`, `accountd`, `logind`, `privd`, `ramfsd`; commands are plain words (`bootlog`, `devctl`). Directory, package, binary and log tag use these names. Messages say what broke ("dispd crashed").
- **British spelling** and the existing plain voice in docs and comments.
- **Commits** end with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. One commit per task unless a step says otherwise; never push or merge (the owner does).
- **Invariants:** every task updates `docs/invariants.md` for the rules it builds or changes, in its own step; each spec §19 invariant lands in the task that builds the code, with its test named.
- **Boot checks** match log lines (tag, substring) as in phase 6; every new `selftest` check logs `selftest  <check> passed`; a boot fails on `selftest  FAILED`, on the kernel's `PANIC` line, and on the services boot's existing fail-on lines.
- **The spec's numbers, verbatim** (this plan's share):
  - copy targets under TCG: a 320×200 frame scaled ×6 and copied in **at most 20 ms**; a full-screen terminal scroll **at most 30 ms**; a screen switch **at most 100 ms**; measured at **1920×1200**;
  - the log ring is **about 256 KiB**; levels `debug`, `info`, `warn`, `error`, plus `ok` (kernel setup lines only); the panic page shows **up to 20** of the last records;
  - a stream direction holds **about 64 KiB** (decided: exactly 65 536 bytes);
  - `sumi.panic=halt` (default) and `sumi.panic=reboot:N`.
- **New ABI** (`sumi-abi`; each with docs in the existing style, errors in order, and a host test pinning numbers and layouts):

| Item | Value |
|---|---|
| `SYS_FRAMEBUFFER_CLAIM` | 61: `framebuffer_claim(fb, out: *mut FramebufferInfo) → memory object` (Task 5) |
| `SYS_LOG_WRITE` | 62: `log_write(h, level, ptr, len) → len` (Task 4) |
| `SYS_LOG_READER_CREATE` | 63: `log_reader_create(source) → reader` (Task 4) |
| `SYS_LOG_READ` | 64: `log_read(reader, buf, len) → bytes` (Task 4) |
| `SYS_LOG_PANIC_REPORT` | 65: `log_panic_report(source, buf, len) → length` (Task 6) |
| `SYS_STREAM_CREATE` | 66: `stream_create(flags, out: *mut [u64; 2]) → 0` (Task 7) |
| `SYS_STREAM_WRITE` | 67: `stream_write(h, ptr, len) → count` (Task 7) |
| `SYS_STREAM_READ` | 68: `stream_read(h, ptr, len) → count` (Task 7) |
| `SYS_JOB_SUSPEND` | 69: `job_suspend(job) → token` (Task 8) |
| levels | `LOG_DEBUG = 0`, `LOG_INFO = 1`, `LOG_WARN = 2`, `LOG_ERROR = 3`, `LOG_OK = 4` (kernel only) |
| `LogRecord` | header 40 bytes: `seq: u64` @0, `time_ns: u64` @8, `pid: u64` @16, `app: u64` @24, `level: u8` @32, `tag_len: u8` @33, `text_len: u16` @34, reserved `u32` @36; then the tag, the text, zero padding to a multiple of 8 |
| `LOG_TEXT_MAX` | 440 bytes of text per record (longer lines continue in the next record, same time and tag) |
| `FramebufferInfo` | 24 bytes: `width: u32` @0, `height: u32` @4, `stride: u32` @8 (pixels per row), `red_shift: u8` @12, `green_shift: u8` @13, `blue_shift: u8` @14, reserved @15, `size: u64` @16 |
| `STREAM_CAPACITY` | 65 536 (bytes per direction) |
| rights | `FRAMEBUFFER_RIGHTS = WRITE \| DUPLICATE \| TRANSFER`; `FRAMEBUFFER_MEMORY_RIGHTS = READ \| WRITE \| MAP`; `LOG_SOURCE_RIGHTS = READ \| DUPLICATE \| TRANSFER`; `LOG_READER_RIGHTS = READ \| WAIT \| DUPLICATE \| TRANSFER`; `STREAM_RIGHTS = READ \| WRITE \| WAIT \| DUPLICATE \| TRANSFER`; `SUSPEND_TOKEN_RIGHTS = DUPLICATE \| TRANSFER` |
| `LOG_READERS_MAX` | 16 live log readers (`NoMemory` past it) |

## Review Focus

1. **A record overwritten while a reader is copying it, or cut off by a panic mid-write,** must never reach a reader or the panic page half old and half new: the reader skips it and the gap shows as missing sequence numbers. Tests: `log_reader_sees_gap_not_torn` and `panic_skips_half_written_record` (Task 4).
2. **The display manager dying while a mapping of the framebuffer is still live in another of its threads** must not hand the screen back early: the kernel takes the screen back only when the claimed memory object dies (last handle and last mapping). Test: `framebuffer_takeback_waits_for_last_mapping` (Task 5).
3. **A pipe's writer duplicated into two processes**: the reader sees end of input only after both writers are gone, and the data both wrote, in order per writer. Test: `stream_eof_after_every_writer` (Task 7).
4. **A suspended job that is killed** (Ctrl+C on a stopped job, or `logind` ending a session) must end at once, without waiting for its token to close. Test: `kill_ends_a_suspended_job` (Task 8).
5. **A kernel heap fragmented on purpose by a user** (many charged objects of mixed sizes freed in a pattern) must keep every alloc and free within a fixed number of steps. Test: `heap_steps_bounded_when_fragmented` (Task 3).

---

### Task 1: The copy-cost measurement

**Files:**
- Create: `crates/sumi-blit/{Cargo.toml,src/lib.rs,src/tests.rs}` (`no_std`, no allocation), `user/testprogs/src/bin/blit_cost.rs`.
- Modify: `Cargo.toml` (member and default member), `xtask/src/image.rs` (`resolution: 1920x1200` in the Limine entry), `kernel/src/klog.rs` (a boot line naming the framebuffer), `kernel/src/user/mod.rs` (`test_hooks::framebuffer_object`), `kernel/src/user/process.rs` or the ktest module that runs ring-3 test programs (`ktest!(blit_cost)`), `xtask/src/user.rs` (`SUMI_TEST_BLIT_COST_ELF`), `user/testprogs/Cargo.toml`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` (the numbers and the decision).

**Interfaces:**
- Produces (`sumi-blit`; `dispd` uses it in 7c):
  - `pub struct Format { pub red_shift: u8, pub green_shift: u8, pub blue_shift: u8 }`; `pub struct Rect { pub x: u32, pub y: u32, pub w: u32, pub h: u32 }` with `fn clip(self, w: u32, h: u32) -> Option<Rect>`.
  - `pub fn copy_rect(dst: &mut [u32], dst_stride: usize, src: &[u32], src_stride: usize, rect: Rect, dst_x: u32, dst_y: u32)`: rows copied with `copy_from_slice` (the compiler's memcpy).
  - `pub fn scale_blit(dst: &mut [u32], dst_stride: usize, src: &[u32], src_w: u32, src_h: u32, sx: u32, sy: u32, dst_x: u32, dst_y: u32)`: each source row expanded once into the first destination row (each pixel repeated `sx` times), then that row copied `sy − 1` times below it (spec §6.4's "duplicating whole rows").
  - `pub fn scale_blit_indexed(dst, dst_stride, src: &[u8], palette: &[u32; 256], src_w, src_h, sx, sy, dst_x, dst_y)`: the same through a palette.
  - `pub fn crc32(pixels: &[u32], stride: usize, rect: Rect) -> u32` (for test logs in 7c; IEEE polynomial, table built at compile time).
- Produces (kernel, ktest builds only): `user::test_hooks::framebuffer_object() -> Option<(Object, u32)>`: a physical memory object over the framebuffer's pages (bypassing the kernel-owned check, which refuses them to `mmio_create`), rights `READ | WRITE | MAP`, plus nothing else; Task 5 removes it.
- Produces (xtask): every boot's Limine entry gets `resolution: 1920x1200` (Limine v11 `CONFIG.md`; OVMF's QEMU video driver offers 1920×1200 and the default 16 MiB of VGA memory holds it). The kernel logs `fb  1920x1200, stride 1920, 32 bpp  ok` (tag `fb`), and `normal_boot_check` expects (`fb`, `1920x1200`). If OVMF does not set the mode, add `-device VGA,xres=1920,yres=1200` to `qemu::base_command` and say so in the commit.
- `blit_cost` (bootstrap `debug_log`, `fb` (the hook's object), `info` (`width`, `height`, `stride` as three `u32` in one message on a channel)): maps `fb` and a 9 MiB source object; runs each case 5 times and logs the median, in ms with one decimal: `blit_cost  frame 1920x1170 N ms; line 1920x17 N ms; scroll N ms; x6 320x200 N ms; x6 indexed N ms`. "frame" and "scroll" are a full copy of the area above a 30-pixel status row (1920×1170); "line" a 17-pixel band (one text line at 14 px JetBrains Mono); "x6" `scale_blit` of a 320×200 source centred. It checks each copy's CRC against the source's and exits 1 on a mismatch, 0 otherwise.

- [ ] **Step 1: Write the failing tests.** Host (`sumi-blit`): `copy_rect_copies_only_the_rect` (a 64×64 destination of zeros, a source of distinct values, rect (3, 5, 10, 7) at (20, 30): exactly those 70 pixels change, each equal to its source); `copy_rect_clips_nothing_out_of_range` (a rect past the destination is a caller error: `Rect::clip` returns `None` and `copy_rect` is not called; pin `clip`'s results for the four edges); `scale_x6_is_square_and_centred` (a 2×2 source with four colours into a 1920×1200 destination at the offset `dispd` would use: every 6×6 block holds one colour; outside it untouched); `scale_5x6_tall_pixels` (spec §9.4 B: 320×200 with `sx = 5`, `sy = 6` fills 1600×1200); `indexed_uses_the_palette`; `crc32_known_value` (`crc32` of the bytes `"123456789"` read as one row of 4-byte pixels padded with zero pixels, against a value computed by a bytewise reference in the test). ktest `blit_cost` spawns the program with the hook's object and requires exit 0 within 120 s.
- [ ] **Step 2:** Run `cargo test -p sumi-blit`. Expected: FAIL (no crate).
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, then `cargo xtask ktest blit_cost --repeat 3` on an otherwise idle machine. Expected: PASS and three `blit_cost` lines.
- [ ] **Step 5: Decide and record.** In the follow-ups file under "Phase 7: consoles", write the three runs' numbers and compare them with the targets (×6 ≤ 20 ms; scroll = frame ≤ 30 ms; switch = frame ≤ 100 ms). Then exactly one of:
  - **All met** (expected): "copy, as planned"; nothing else changes.
  - **A target missed by the ring-3 soft-float build:** say which. Plan 7c Task 4 (`dispd`) measures again from `dispd` itself, built for `x86_64-unknown-sumi` with SSE, and logs `dispd  copy: frame N ms, x6 N ms` at its first start; the decision moves there.
  - Plan 7c then follows its own contingency (7c Task 4 step "Contingency"): first faster copies (only damaged rows; SSE `copy_from_slice` in the SSE build; row duplication already here); only if `dispd`'s own numbers still miss, the extra 7c task "Revocable framebuffer views" is inserted before the borrowing task.
- [ ] **Step 6:** Commit (`feat: copy-cost measurement at 1920x1200 (sumi-blit)`).

### Task 2: Renames: `init`, `supervisor`, `nsd`, `devd`

**Files:**
- Rename (with `git mv`): `user/mizu` → `user/init`, `user/bunchin` → `user/supervisor`, `user/ma` → `user/nsd`, `user/fudebako` → `user/devd` (package, binary and directory names).
- Modify: `Cargo.toml` (members), `xtask/src/{user.rs,main.rs,image.rs}` (programs, ramdisk paths `bin/init`, `bin/supervisor`, `bin/nsd`, `bin/devd`, every boot-check tag and text such as `("mizu", "gave up on crashy")` → `("init", …)`, `SUMI_MA_ELF` → `SUMI_NSD_ELF`), `kernel/src/main.rs` (`bin/init`, process name `init`, the `kmain` lines), `kernel/src/user/mod.rs` (embedded ELF names, comments), `user/sumi-rt/src/{supervise.rs,ns.rs,serve.rs,driver.rs}` (names in docs and log text; the supervisor program path `/boot/bin/supervisor`), `crates/sumi-config/src/{lib.rs,tests.rs}` (`parent = init`; `MIZU_RESERVE_*` → `INIT_RESERVE_*`), `crates/sumi-ns/src/*` (`ma_reserve` → `nsd_reserve`, `MA_CAP_*` → `NSD_CAP_*`, docs), `crates/sumi-supervise`, `user/conf/*.conf`, `user/testconf/services.conf`, `user/testprogs/src/bin/*.rs` (comments and expected texts), `docs/invariants.md` (Words list and every entry), `docs/names.md` (drop "until then the code still uses the old names").
- Do not rewrite history files: older plans and specs keep the old names (they describe what was built then).

**Interfaces:**
- Produces: the four names above everywhere code, configs, log tags and boot checks mention them. `grep -rnw "mizu\|bunchin\|ma\|fudebako" --include='*.rs' --include='*.conf' --include='*.toml' kernel crates user xtask` finds nothing but deliberate history notes (`ma` as a word needs care: match `\bma\b` and `ma_`, `MA_`).

- [ ] **Step 1:** Run `cargo xtask test` before the change. Expected: PASS (the baseline).
- [ ] **Step 2: Rename** as in Files, as one change. Check the four greps (`mizu`, `bunchin`, `\bma\b|ma_|MA_`, `fudebako`) return nothing outside comments that state history.
- [ ] **Step 3:** Run `cargo test`, then `cargo xtask test`. Expected: `xtask: all tests passed` with the renamed tags (`init  gave up on crashy`, `nsd  namespace up`, `devd  i8042 → /dev/kbd0 /dev/mouse0`).
- [ ] **Step 4: Invariants.** Every entry and the Words list use the new names; the "As of" line names this commit.
- [ ] **Step 5:** Commit (`refactor: rename mizu, bunchin, ma, fudebako to init, supervisor, nsd, devd`).

### Task 3: A bounded kernel heap

Coordinator ruling (hardening round's final review): `linked_list_allocator` walks its whole free list on every alloc and free, under a test-and-set lock with interrupts off, and users fragment it through charged kernel objects. That breaks L7.

**Files:**
- Modify: `kernel/src/mm/heap.rs` (rewritten), `kernel/Cargo.toml` (drop `linked_list_allocator`), `kernel/src/sched/budget.rs` (`HEAP_STEP_BUDGET`), `docs/invariants.md`.

**Interfaces:**
- Produces (`mm::heap`), same region (`HEAP_START`, `HEAP_SIZE` = 64 MiB, eagerly mapped as today):
  - **Decision:** size classes 16, 32, 64, 128, 256, 512, 1024, 2048 bytes, each a singly linked free list of objects carved from 4 KiB slab pages (alloc and free O(1)); a slab page whose last object is freed goes back to the page allocator (a per-page count in a side table indexed by page number, O(1)). Larger requests and slab pages come from a **buddy allocator** over the region in page units, orders 0 to 14 (4 KiB to 64 MiB), with one free list per order and a bitmap per order: alloc splits at most 14 times, free merges at most 14 times. Alignment above the size class (≤ 4096) is met by the class of the larger of size and align; above 4096 by the buddy order (buddy blocks are aligned to their size).
  - All of it under one `IrqSpinLock<Heap>` (`sync.rs`, ticket lock, interrupts off while waiting and held), a leaf: nothing is taken under it.
  - `pub const HEAP_STEP_BUDGET: u64 = 2 * 15 + 2` in `sched::budget`; `budget::step()` once per list operation and once per split or merge.
  - `pub fn free_bytes() -> usize` (ktest and the `heap` boot line).
- The `heap` boot line keeps its text.

- [ ] **Step 1: Write the failing test** (`mm::heap::tests`): `heap_steps_bounded_when_fragmented` (Review Focus 5). Seeded xorshift: allocate 20 000 blocks of sizes drawn from 8 to 9000 bytes, free every other one in a scattered order (so the old allocator holds about 10 000 holes). Then (a) `measure` 1000 alloc/free pairs of random sizes: the most steps of any one operation ≤ `HEAP_STEP_BUDGET`; (b) time 1000 alloc/free pairs of 48 bytes now and on a fresh heap state of 16 holes (made the same way with 32 blocks): the ratio is below 4. Under `linked_list_allocator`, (b) fails by orders of magnitude (its cost grows with the holes) and (a) reports 0 steps, which the test also refuses (`steps > 0` for the first alloc). Also `heap_round_trips_every_class` (every class and orders 0–4: data written survives, freed memory is reused) and `heap_out_of_memory_is_null` (allocating past 64 MiB returns null, and frees afterwards restore `free_bytes()`).
- [ ] **Step 2:** Run `cargo xtask ktest heap_steps_bounded_when_fragmented`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. Remove the `IrqSafeHeap` wrapper and its comment; the module docs state the classes, the buddy orders, the step bound and the lock.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS (the whole suite exercises the new heap).
- [ ] **Step 5: Invariants.** L7 drops the heap from its open gap and its *Where* adds `heap::alloc`, `heap::dealloc` kernel/src/mm/heap.rs; *Checked by* adds `heap_steps_bounded_when_fragmented`. L6 lists the heap lock as a leaf.
- [ ] **Step 6:** Commit (`feat: bounded kernel heap: size-class slabs and a buddy allocator`).

### Task 4: The log ring, levels, unforgeable tags and log readers

**Files:**
- Create: `kernel/src/log_ring.rs`, `kernel/src/object/log.rs` (`LogSource`, `LogReader`), `kernel/src/user/syscalls/log.rs`, `user/testprogs/src/bin/log_rules.rs`.
- Modify: `kernel/src/klog.rs` (every line also becomes a record; `Level::Debug` used), `kernel/src/user/syscalls/mod.rs` (`debug_write` = `log_write` at info; `Sanitized`), `kernel/src/object/mod.rs` (`Object::LogSource`, `Object::LogReader`), `kernel/src/sched/deferred.rs` (reader notification), `kernel/src/user/mod.rs` (`init_bootstrap` adds `log_source`), `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `crates/sumi-config/src/{lib.rs,tests.rs}` (`Grant::LogSource`, word `log_source`, `init`'s direct children only), `user/sumi-rt/src/supervise.rs` (`Ctx::log_source`), `user/init/src/main.rs`, `xtask/src/user.rs`, `docs/invariants.md`.

**Interfaces:**
- Produces (kernel, `log_ring`): a static ring of `LOG_SLOTS = 512` slots of `LOG_SLOT_BYTES = 512` (256 KiB). Slot `seq % LOG_SLOTS` holds record `seq`. Each slot has a `stamp: AtomicU64` written `2 * seq + 1` before the body and `2 * seq + 2` after it (Release); a reader copies the body and accepts it only if the stamp read before and after is the same even value for the `seq` it wants (a seqlock per slot).
  - `pub fn append(level: u8, pid: u64, app: u64, tag: &str, text: &str)`: under `RING: IrqSpinLock<RingHead>` (a leaf) takes the next sequence number and writes the slot; splits text longer than `LOG_TEXT_MAX` into continuation records with the same time and tag; then calls `deferred::kick_log()` (constant work).
  - `pub fn read(from_seq: u64, out: &mut [u8]) -> (usize, u64)`: whole records from `from_seq` (or the oldest still held, if later) that fit, in the wire format; returns bytes written and the next sequence number. A slot whose stamp does not match is skipped (Review Focus 1).
  - `pub fn last_records_unlocked(n: usize, f: impl FnMut(&RecordView))`: for the panic page; takes no lock.
- Produces (objects): `LogSource` (one static; `Object::LogSource`; in init's bootstrap as `log_source` with `LOG_SOURCE_RIGHTS`); `LogReader { cursor: Mutex-free AtomicU64, observers: ObserverList, waiters: WaiterList }` (`Object::LogReader(Arc<LogReader>)`), at most `LOG_READERS_MAX` alive (`NoMemory`), charged to the creating job. `SIG_READABLE` while `ring.next_seq > cursor`. `deferred::kick_log()` sets a pending flag and wakes the core's deferred-work thread, which walks the live readers (at most 16) and notifies those that became readable, interrupts on (S13).
- Produces (syscalls): `log_write(h, level, ptr, len)` (`h` a debug-log handle with `WRITE`; `level` 0–3, else `Invalid`; text sanitised as `debug_write`'s; tag, pid and app filled in by the kernel from the caller); `debug_write` is `log_write` at `LOG_INFO`. `log_reader_create(source)` (`READ`), `log_read(reader, buf, len)` (`READ`; returns bytes; advances the cursor past what it returned; `Invalid` if `len` holds no record, so a 512-byte buffer always works). Records at `LOG_DEBUG` go to the ring and serial, never to the screen.
- `Sanitized` (follow-ups "debug_write sanitizing gaps"): a backslash is shown as `\\`; characters of categories Zl, Zp and Cf (bidi overrides included) as `\u{NNNN}`.
- Produces (`sumi-rt`): `log_write(h, level, &str)`, `log_reader_create`, `log_read(reader, &mut [u8]) -> Result<usize, Error>`, and `sumi_rt::log::Records<'a>` (an iterator over a buffer of records, yielding `LogRecordView { seq, time_ns, pid, app, level, tag: &str, text: &str }`; the decoder is `sumi_abi::LogRecord::parse(&[u8]) -> Option<(LogRecordView, usize)>`, host-tested).
- Produces (`sumi-config`): grant word `log_source`, accepted only on `init`'s direct children (like `hardware_authority`).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-abi`): `log_record_layout_is_stable` (offsets above, header 40 bytes, padding to 8); `log_record_parse_rejects_truncation` (every prefix of a valid two-record buffer parses the first record or nothing, never a short one).
  - Host (`sumi-config`): `log_source_only_for_init_children`.
  - ktest `log_ring_keeps_order_and_levels`: 10 records at each level; a reader sees all, in order, levels and tags as written.
  - ktest `log_ring_overwrites_and_counts`: 1000 records through a 512-slot ring: a reader created first and not read until the end sees records 488.. onward, and its first `seq` minus the expected one is the gap (488).
  - ktest Review Focus 1 `log_reader_sees_gap_not_torn`: a test hook holds a writer between the two stamp writes of slot k; a concurrent `read` returns the records before and after k and not k.
  - ktest `panic_skips_half_written_record`: the same held writer; `last_records_unlocked(20, ..)` yields 19 whole records and skips k.
  - ktest `reader_readable_after_append`: `wait_async(reader, SIG_READABLE)` posts once a record is appended, from the deferred-work thread with interrupts on.
  - `log_rules` (ring 3, given `log_source` and `debug_log`): writes at each level and reads them back with its own pid, app and process name as the tag; `log_write` with level 4 or 9 is `Invalid`; text with `\n`, ESC, `\` and U+202E comes back as `\x0a`, `\x1b`, `\\`, `\u{202e}`; a reader handle with `WAIT` only is `AccessDenied` for `log_read`; 16 readers succeed and the 17th is `NoMemory`, one closed lets one more be made; `log_read` with `len = 8` is `Invalid`.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. `klog::emit` appends a record (pid 0, app 0, the module tag) after drawing the line; user lines through `log_write` keep their screen and serial form.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5: Invariants.** New **B10. The system log is a fixed ring whose tags cannot be forged, and a reader never sees a torn record** (`append`, `read`, `last_records_unlocked` kernel/src/log_ring.rs; `log_write`; tests above) **tested**. New **B11. Only holders of the log source read the system log** (`LogSource` in init's bootstrap only; `log_source` grant for `init`'s direct children; `log_rules`, `log_source_only_for_init_children`) **tested**. B3 adds `log_source` to init's bootstrap set (its `no_debug_authority_by_default` names). L6 adds the ring lock as a leaf. S13 adds the log readers to what the deferred-work thread notifies. The follow-ups' sanitizing gaps close.
- [ ] **Step 6:** Commit (`feat: kernel log ring with levels and tags; log readers`).

### Task 5: The framebuffer object: handover and take-back

**Files:**
- Create: `kernel/src/object/framebuffer.rs`, `user/testprogs/src/bin/fb_rules.rs`.
- Modify: `kernel/src/klog.rs` (`hand_over_screen`, `take_screen_back`; `KeptFramebuffer` gains `phys` and `size`), `kernel/src/boot.rs` (`Framebuffer::validate`), `kernel/src/object/{mod.rs,memory.rs}` (`Kind::Framebuffer`), `kernel/src/mm/vmm.rs` (map with the kernel mapping's cache bits), `kernel/src/user/syscalls/{mod.rs,memory.rs}`, `kernel/src/user/mod.rs` (`init_bootstrap` adds `framebuffer`; remove Task 1's hook, `blit_cost` now claims through the syscall), `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `crates/sumi-config/src/{lib.rs,tests.rs}` (`Grant::Framebuffer`, word `framebuffer`, init's direct children only), `user/sumi-rt/src/supervise.rs`, `user/init/src/main.rs`, `docs/invariants.md`.

**Interfaces:**
- **Decision (spec §6.2 point 3 [builder]): an explicit claim call**, not claim on first map. The handover happens at one system call that can fail (`Busy`), so a second display manager is refused at a clear point, and mapping stays a plain memory-object operation.
- Produces (kernel): `framebuffer::Framebuffer` (static, `Object::Framebuffer(&'static Framebuffer)`, present only when `klog` has a kept framebuffer), `claim(&self, job: &Arc<Job>) -> Result<(Arc<MemoryObject>, FramebufferInfo), Error>`: `Busy` while a claimed object lives; makes a `MemoryObject` of `Kind::Framebuffer` over the framebuffer's pages (no frames owned; `vmo_read`/`vmo_write` `Invalid`; never pinned, never executable; mapped with the PAT/PCD/PWT bits of the kernel's own mapping of the same frames, read from its page-table entry, so no page is mapped with two cache types), then `klog::hand_over_screen()` (the sink's console becomes `None`; lines still go to serial and the ring; `KEPT_FRAMEBUFFER` stays, B8). `Drop` of that object (last handle and last mapping, M5) calls `klog::take_screen_back()`: a fresh console over the kept mapping, then the warn line `fb  display manager ended; the kernel draws the log again`.
- `boot::Framebuffer::validate(&self) -> bool` (follow-ups "surface contract"): `width ≤ stride`, each shift in {0, 8, 16, 24} and the three distinct, `2 * BOOT_LOG_PADDING_X_PX < width` and `2 * BOOT_LOG_PADDING_Y_PX < height`; an invalid one is treated as no framebuffer (the existing warning line).
- Produces (`sumi-rt`): `framebuffer_claim(fb: Handle) -> Result<(Handle, FramebufferInfo), Error>`.
- Produces (`sumi-config`): grant word `framebuffer` (init's direct children only).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-abi`): `framebuffer_info_layout_is_stable`. Host (`sumi-config`): `framebuffer_only_for_init_children`.
  - `fb_rules` (ring 3, given `framebuffer`, `debug_log`): claim returns 1920×1200 with `stride ≥ width` and `size == stride * height * 4`; a second claim is `Busy`; `vmo_read` and `vmo_map(.., MAP_EXEC)` on the object are `Invalid`/`AccessDenied`; `handle_duplicate(obj, TRANSFER)` is `AccessDenied` (the claim cannot be passed on); a debug-log handle as `fb` is `WrongType`; it maps the object, fills it with one colour, logs `fb_rules  painted`, closes the handle but keeps the mapping 200 ms (the screen stays claimed: a second claim is still `Busy`), unmaps, and the next claim succeeds; exits 0.
  - ktest `framebuffer_handover_and_takeback`: runs `fb_rules`; while it holds the claim, a kernel log line reaches serial and the ring but `klog`'s screen cell count does not move; after it exits the warn line is logged and the count moves again.
  - ktest Review Focus 2 `framebuffer_takeback_waits_for_last_mapping`: a kernel-side claim mapped into a test address space; dropping the handle leaves the screen claimed until the mapping goes.
  - ktest `invalid_framebuffer_is_none`: `validate` on contracts with `width > stride`, two equal shifts, a shift of 3: all false.
  - The should_panic boot `panic_after_console_handover` keeps passing (B8).
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5: Invariants.** B8's last sentence becomes: the handover keeps the mapping (`hand_over_screen` never unmaps). New **B12. The framebuffer has at most one claim, and the kernel takes the screen back when the claimed object dies** (`Framebuffer::claim`, `take_screen_back`; `fb_rules`, `framebuffer_handover_and_takeback`, `framebuffer_takeback_waits_for_last_mapping`) **tested**. X4 notes the framebuffer kind (no frames, never executable or pinned, cache bits of the kernel's mapping). B3 adds `framebuffer`.
- [ ] **Step 6:** Commit (`feat: framebuffer object with handover and take-back`).

### Task 6: The panic page, `sumi.panic=`, restart and the kept report

**Files:**
- Create: `crates/sumi-panic/{Cargo.toml,src/lib.rs,src/tests.rs}` (`no_std`, no allocation: page layout and the kept record), `kernel/src/panic_page.rs`, `kernel/src/arch/x86_64/reset.rs`.
- Modify: `kernel/src/panic.rs`, `kernel/src/klog.rs` (`panic_print` draws the page), `crates/sumi-acpi/src/lib.rs` (`find_fadt`, `Fadt::reset`), `kernel/src/arch/x86_64/acpi.rs`, `kernel/src/mm/pmm.rs` (exclude the kept page), `kernel/src/main.rs` (the boot-log warning), `kernel/src/user/syscalls/log.rs` (`log_panic_report`), `kernel/src/ktest.rs` (`sumi.panic_test_wait`), `xtask/src/{image.rs,main.rs,qemu.rs}` (build info; two panic boots), `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `Cargo.toml`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-panic`):
  - `pub struct Report<'a> { what: &'a str, location: &'a str, core: u32, cores: u32, thread: ThreadLine<'a>, uptime_ns: u64, build: Build<'a>, records: &'a [RecordLine<'a>], behaviour: Behaviour }`; `ThreadLine::{Process { name, pid, thread }, Kernel { name }}`; `Behaviour::{Halt, Reboot { seconds }}`.
  - `pub fn page(report: &Report, out: &mut impl PageOut)`: emits spec §8.1's page line by line with a role per span (`Seal`, `Fg`, `Dim`, `ErrorOnFace`, `StatusRow`): title `■ Sumi has stopped`, the two sentences, `what`/`where`/`core`/`build` rows with dim labels, `last log lines` (time, tag, text), the kept-report sentence, and `Press any key to restart.` or `Restarting in N s. Press any key to restart now.`; the status row `■ Sumi · sumi    kernel panic` with `kernel panic` the only `ErrorOnFace` span, and `any key restarts` at the right.
  - `pub struct KeptRecord` in one 4 KiB page: `magic: u64 = 0x5355_4D49_5041_4E43` ("SUMIPANC"), `boot_id: u64`, `uptime_ns: u64`, `len: u32`, `crc32: u32` (of the text), `text: [u8; 4064]`; `encode(&mut [u8; 4096], boot_id, uptime_ns, text)`, `decode(&[u8; 4096]) -> Option<KeptView>` (magic, length bound and checksum checked).
- **Decision (spec §8.4 [builder]): the kept page is at a fixed physical address**, `sumi.panic_keep=0xADDR` with default `0x0400_0000` (64 MiB: above OVMF's decompressed firmware volumes, which end below 24 MiB, and below the top-down allocations of OVMF and Limine). At boot, if that page lies in a usable region it is taken out of the frame allocator before `pmm::init` hands anything out; otherwise the feature is off with the warn line `panic  kept report off: 0x… is not usable RAM`. Linux's ramoops takes its region as a boot option the same way.
- Produces (kernel):
  - `panic` (after stopping the other cores and the serial report): builds a `Report` (per-CPU data for core and thread; `time` for uptime; `option_env!("SUMI_GIT_COMMIT")`, `SUMI_BUILD_DATE` and the package version for `build`; `log_ring::last_records_unlocked(20, ..)`), draws it with `panic_page::draw` over a fresh console from `KEPT_FRAMEBUFFER` (red only in the status row), writes the same text to serial and into the kept page, then waits: `sumi.panic=halt` (default) polls the keyboard controller (status port 0x64 bit 0, data 0x60) with interrupts off and restarts on any key; `sumi.panic=reboot:N` counts down on the last line (TSC) and restarts at 0 or on a key.
  - `reset::restart() -> !`: the FADT's reset register (`RESET_REG_SUP`, I/O or memory space) with its value; else port 0xCF9 (write 0x02 then 0x06); else the keyboard controller (0xFE to 0x64); else a triple fault (an empty IDT and `int3`). Logs on serial which one it tries: `panic: restarting through <acpi reset register|0xcf9|keyboard controller|triple fault>`.
  - At boot: if the kept page holds a valid record, the boot log's second line is the warn line `panic  last boot ended in a kernel panic after 14:07 (port.rs:412); bootlog --panic` (uptime as mm:ss, the file name and line of `where`), and the record stays readable until the next panic overwrites it.
  - `log_panic_report(source, buf, len)`: copies the kept text (`READ` on the log source); returns its length, 0 when there is none; `Invalid` if `len` is shorter than the text.
- Produces (xtask): `SUMI_GIT_COMMIT` (`git rev-parse --short HEAD`) and `SUMI_BUILD_DATE` (`7 Dec 2026` form, from `date`) in the kernel build's environment. Two new boots in `cargo xtask test`, each a ktest kernel with `sumi.ktest=panic_page_report sumi.panic_test_wait=1`, run **without** `-no-reboot` (a `qemu::command_allowing_reset` variant) and with a monitor:
  - `panic_halt`: script `Expect("panic", "page drawn, waiting for a key")`, `Monitor("sendkey a")`, `Expect("panic", "restarting through")`, then on the second boot `Expect("panic", "last boot ended in a kernel panic")` and `Expect("ktest", "panic_page_report passed")`.
  - `panic_reboot`: the same kernel with `sumi.panic=reboot:2`, no key: `Expect("panic", "restarting through")` within 10 s of `page drawn`, then the second boot's two lines.
- ktest `panic_page_report` (with `sumi.panic_test_wait=1` `ktest::on_panic` returns to the real panic path instead of exiting): if the kept page holds a report, it checks `what` contains `deliberate panic for the page test` and its `where` names `kernel/src/panic_page.rs`, logs `ktest  panic_page_report passed` and exits successfully; otherwise it logs a few records and panics with that message.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-panic`): `page_matches_the_spec_text` (a fixed `Report` renders exactly spec §8.1's lines, with `last log lines` holding two records); `only_the_status_row_is_red` (exactly one `ErrorOnFace` span, `kernel panic`, on the status row); `reboot_line_counts_down`; `kept_record_round_trips`, `kept_record_rejects_bad_checksum`, `kept_record_rejects_every_truncated_length` (a `len` past 4064 or a flipped text byte is `None`).
  - Host (`sumi-acpi`): `fadt_reset_register_found` on a hand-built FADT like q35's (reset register I/O 0xCF9, value 0x06, flag set) and `fadt_without_reset_flag_has_none`; every truncation of the FADT image is an error.
  - The two xtask boots above, and the existing should_panic boots (which keep exiting through `on_panic`) keep passing.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. The panic path still allocates nothing and waits on no lock (B4, B6).
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5: Invariants.** B4 adds: the panic page and the kept record are built without allocating or locking. New **B13. A panic shows one report page, waits for a key (or counts down) and restarts by the first reset path that works; its text is kept across a warm restart** (`panic` panic.rs, `restart` reset.rs, `KeptRecord`; `page_matches_the_spec_text`, `only_the_status_row_is_red`, the `panic_halt` and `panic_reboot` boots) **tested**. Open gaps: the kept page's fixed address is checked under QEMU only.
- [ ] **Step 6:** Commit (`feat: kernel panic page, sumi.panic=, restart paths and the kept report`).

### Task 7: The stream object

**Files:**
- Create: `kernel/src/object/stream.rs`, `kernel/src/user/syscalls/stream.rs`, `user/testprogs/src/bin/stream_rules.rs`.
- Modify: `kernel/src/object/{mod.rs,wait.rs}`, `kernel/src/user/syscalls/mod.rs`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `xtask/src/user.rs`, `docs/invariants.md`.

**Interfaces:**
- Produces (kernel): `stream::End` (`Object::Stream(Arc<stream::End>)`), two per pair, sharing a core with two byte rings of `STREAM_CAPACITY` (one per direction), the ring memory (2 × 64 KiB) and the core charged to the creating job at creation (kernel bytes). An end dies when its last handle closes (its `Drop` runs once, wherever the handles went); the peer then sees `SIG_PEER_CLOSED`.
  - `write(&self, src: &[u8]) -> Result<usize, Error>`: copies as much as fits; `ShouldWait` when none fits; `PeerClosed` when the peer is gone; 0 bytes is `Ok(0)`.
  - `read(&self, dst: &mut [u8]) -> Result<usize, Error>`: what is there, up to `dst.len()`; `ShouldWait` when empty and the peer lives; `PeerClosed` when empty and the peer is gone (end of input).
  - Signals: `SIG_READABLE` while bytes wait; `SIG_WRITABLE` while room remains and the peer lives; `SIG_PEER_CLOSED`. User copies happen outside the ring lock (copy into a kernel bounce buffer of at most 4 KiB per round, as `channel_write` does), so no user-sized work runs with interrupts off (L7).
- Produces (syscalls): `stream_create(flags, out)` (`flags` must be 0; ends with `STREAM_RIGHTS`); `stream_write` needs `WRITE`; `stream_read` needs `READ`. Decided: a pipe hands the write end duplicated with `WRITE | WAIT | DUPLICATE | TRANSFER` and the read end with `READ | WAIT | DUPLICATE | TRANSFER` (spec §11.3).
- Produces (`sumi-rt`): `stream_create() -> Result<(Handle, Handle), Error>`, `stream_write(h, &[u8]) -> Result<usize, Error>`, `stream_read(h, &mut [u8]) -> Result<usize, Error>`.

- [ ] **Step 1: Write the failing tests.**
  - `stream_rules` (ring 3): 100 000 bytes written in a loop reach the other end in order (writing waits on `SIG_WRITABLE` when `ShouldWait`); a 70 000-byte write into an empty direction returns 65 536 (partial write) and the next returns `ShouldWait`; reading 10 bytes then lets exactly 10 more in; reading an empty stream is `ShouldWait`; after the writer's only handle closes, the reader reads what was left, then `PeerClosed`; writing to a stream whose reader is gone is `PeerClosed`; a read-end duplicate with `READ` only gets `AccessDenied` from `stream_write`, a write-end with `WRITE` only from `stream_read`; `flags = 1` is `Invalid`; `wait_async` on `SIG_READABLE` posts after a write.
  - ktest Review Focus 3 `stream_eof_after_every_writer`: the write end duplicated into two ring-3 writers (`exit_zero`-like `streamwriter` program writing `a×1000` or `b×1000`); the reader gets `PeerClosed` only after both exit, and 2000 bytes in all with each writer's bytes in order.
  - ktest `stream_charged_to_creator`: the creating job's kernel bytes rise by at least 2 × 65 536 at create and return to the start after both ends close.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** New **C6. A stream moves bytes in order, never more than its ring holds, and its reader sees end of input only when every write handle is gone** (`stream::End::{write,read}`, `Drop`; `stream_rules`, `stream_eof_after_every_writer`, `stream_charged_to_creator`) **tested**. L7's *Where* adds the stream's bounce-buffer rounds.
- [ ] **Step 6:** Commit (`feat: stream object for pipes`).

### Task 8: Job suspend tokens

**Files:**
- Create: `user/testprogs/src/bin/suspend_rules.rs`, `user/testprogs/src/bin/counter.rs` (increments a word in a shared memory object forever).
- Modify: `kernel/src/object/{job.rs,mod.rs}` (`SuspendToken`, suspend counts), `kernel/src/sched/mod.rs` (`stop_if_suspended`), `kernel/src/arch/x86_64/{syscall.rs,trap.rs}` (call it beside `exit_if_killed`), `kernel/src/user/syscalls/job.rs`, `crates/sumi-abi/src/lib.rs`, `user/sumi-rt/src/lib.rs`, `xtask/src/user.rs`, `docs/invariants.md`.

**Interfaces:**
- **Decisions (spec §12.7 [builder]):** `job_suspend` needs `MANAGE` on the job. A thread stops at its next return to user mode (system call exit, or an interrupt from ring 3), never inside a call body; a thread blocked in a wait stays blocked, and if its wait ends while the job is suspended it stops before returning to user mode. Kernel threads (the deferred-work thread included) are in no job and never stop; packets keep queueing on a suspended process's ports. A kill always wins: a killed thread leaves the stop at once and ends (Review Focus 4).
- Produces (kernel):
  - `Job` gains `suspended: AtomicU32` (its own tokens plus every ancestor's, kept in every job of the subtree) and `resumed: WaiterList`. A child job made while its parent is suspended starts with the parent's count (under the lists lock, as kill pairs with spawn).
  - `SuspendToken { job: Arc<Job> }` (`Object::SuspendToken(Arc<SuspendToken>)`), charged to the caller's job. Making one walks the subtree (each job: `suspended += 1`; each running user thread of it on another core gets the same IPI a kill sends, so it re-enters the kernel and stops). Its `Drop` walks the subtree again (`suspended -= 1`; every job that reaches 0 wakes its `resumed` list). Walks run in thread context, one job's lists lock at a time.
  - `sched::stop_if_suspended()`: if the current process's job has `suspended > 0`, blocks killably on that job's `resumed` list (link, then check, W1) until the count is 0 or the thread is killed. Called with no references held, right before `exit_if_killed` on both paths.
- Produces (syscall): `job_suspend(job) → token` with `SUSPEND_TOKEN_RIGHTS`. Errors: for `job` `BadHandle`, `WrongType`, `AccessDenied`; `Invalid` if the job is killed; `NoMemory`.
- Produces (`sumi-rt`): `job_suspend(job: Handle) -> Result<Handle, Error>`.

- [ ] **Step 1: Write the failing tests.**
  - `suspend_rules` (ring 3, its own child job J running `counter` with a shared object): the counter moves; `job_suspend(J)`; after 50 ms the counter is still (read twice 50 ms apart); closing the token: it moves again; two tokens: closing one leaves it still, closing both resumes; a duplicate of a token is the same token (closing the duplicate alone resumes nothing until the original also closes); a job handle without `MANAGE` is `AccessDenied`; a token for a child job J2 of J made while J is suspended: J2's new process does not run until J's token closes.
  - ktest `suspend_reaches_other_cores`: `counter` pinned on core 2 running in user mode; suspend from core 0; the counter stops within 20 ms.
  - ktest Review Focus 4 `kill_ends_a_suspended_job`: suspend J, then `job_kill(J)`: `SIG_EXITED` on its process within 100 ms, token still open.
  - ktest `holder_death_resumes` (spec: "if the shell dies, its stopped jobs resume"): a ring-3 `suspender` program suspends J and is killed; J's counter moves again.
  - ktest `suspended_wait_completes_then_stops`: a thread in `port_wait` when the job is suspended; a packet arrives; the thread does not return to user mode (its user-visible marker word unchanged) until the token closes.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** New **J12. A suspended job's threads run no user code until its last suspend token closes; a kill still ends them** (spec §19: "A suspended job resumes when its last suspend token closes") (`SuspendToken::new`, `Drop`, `stop_if_suspended`; `suspend_rules`, `suspend_reaches_other_cores`, `kill_ends_a_suspended_job`, `holder_death_resumes`) **tested**. S11 notes the stop sits beside the kill check.
- [ ] **Step 6:** Commit (`feat: job suspend tokens`).

### Task 9: Close the stage

**Files:**
- Modify: `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` (Phase 7 section: what 7a built with commit hashes; "Moved here from phase 6: Job suspend" closed; the sanitizing and surface-contract items closed), `docs/invariants.md` (the "As of" line; Words: *log ring*, *log source*, *log reader*, *stream*, *suspend token*, *framebuffer object*).

- [ ] **Step 1:** Check every invariant entry touched in 7a names an enforcing function that exists and a test that exists (`grep -rn "<name>" kernel crates user xtask`).
- [ ] **Step 2:** Run `cargo test`, then `cargo xtask test` three times. Expected: 3/3 `xtask: all tests passed`.
- [ ] **Step 3:** Commit (`docs: phase 7a as built`).
