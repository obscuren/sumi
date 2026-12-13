# Sumi Phase 10, Stage 1 (the `sumi-kurafs` library) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A portable, host-tested Rust library that formats, opens, changes and commits a Kura pool on any disk: copy-on-write, BLAKE3 in every parent, metadata twice, a chunk map, atomic commits with a ring of kept roots, volumes, directories and files, and a check that proves all of it, surviving a power cut between any two writes and never panicking on a damaged disk.

**Architecture:** One `no_std` + `alloc` crate, `crates/sumi-kurafs`, layered bottom-up: a `Disk` trait (and a simulated disk that can lose power), GPT, the on-disk encodings, a block store (chunk map, allocation, verified and repaired reads), a copy-on-write B-tree with typed keys, the commit protocol and its superblock ring, then volumes, objects, directories and file data on top, and a full check. Nothing here talks to Sumi: `kurafsd` (stage 3) and xtask (stage 2) wire it up later. Every task is host-tested with `cargo test`.

**Tech Stack:** Rust 1.98 (the workspace toolchain), `no_std` + `alloc`, `blake3 = "=1.8.7"` with `default-features = false, features = ["pure"]` (in the local cargo cache; checked to build offline, 2026-12-12). No other dependency, tests included (a seeded xorshift generator lives in `sim`).

**Spec:** `docs/superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md` on branch `kura-design` (rebased onto `main` at 6b0b9ef, phase 7.6 closed): §5 (the format), §5.2 (the fifteen improvements; items 1–6, 10, 12, 13 are this stage's), §5.3 (commits), §5.4 (objects and trees), §6.3 (the freeing margin), §8.1 (damage), §16 (testing), §17 (invariants K1–K4, K7, K8), §19 (stage 1). Snapshots, clones, purge, limits, service storage, `.versions` and scrub scheduling are later stages; this stage leaves their room (birth commits in every pointer, the volume item's fields) and builds none of them.

## Global Constraints

- **Standing rules for implementers.** Never `cargo xtask` (another session uses it). Never push, never merge. No network: `--offline` on every cargo command. Never read, print or copy `conf/accounts.local` or `conf/doom.local`. Never `cargo fmt` at the repository root (`cargo fmt -p sumi-kurafs` is fine). Never `git stash`. Never touch `.worktrees/phase7_6`. Work only in the worktree you were given.
- **Test command:** `cargo test -p sumi-kurafs --offline`. The default run stays under 60 s in debug; longer soaks are `#[ignore]` and run with `cargo test -p sumi-kurafs --offline --release -- --ignored`. Their seeds and counts come from `KURAFS_SEED` and `KURAFS_ITERS` (defaults in each test). `cargo clippy -p sumi-kurafs --offline -- -D warnings` is clean at every task's end.
- **Every new test is seen failing once (RED) before it passes**; the task report quotes the failure.
- **No panics on disk contents** (spec §5.2 item 10, K8). Outside `#[cfg(test)]` the crate has `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, unsafe_code)]`. Every value read from a disk is checked before it is used as an index, a length, a count or a shift; arithmetic on such values is checked (`checked_*`), and a failure is `Damaged`, never an overflow.
- **The library never reads a clock** and never allocates without bound on disk input: every time is a `now_ns: u64` argument; every length taken from disk is checked against the block it came from.
- **Little-endian** for every integer on disk. Every on-disk layout below is exact; a change is a plan change.
- **Where the work happens:** the worktree `.worktrees/phase10-kurafs`, branch `phase10-kurafs`, made from `kura-design` (which holds the spec and this plan).
- **The crate's place:** `crates/sumi-kurafs`, appended at the end of both `members` and `default-members` in the root `Cargo.toml` (one line each; if another branch changed those lines, keep both).
- **Paces.** Only Critical and Important review findings block a task; Minors go to the list Task 10 writes.
- **Commits** end with the co-author trailer of the model that wrote them.

### Fixed names and numbers (used verbatim in every task)

- **Sizes:** `BLOCK = 4096`, `SECTOR = 512`. A pool is a byte range of a disk whose length is a multiple of `BLOCK`; `MIN_POOL_BYTES = 32 << 20`.
- **Pool layout** (in pool blocks, `n` = pool length / `BLOCK`): label A at block 0; ring A at blocks `1..=74`; the data region `DATA_START = 256` .. `n - 256`; ring B at blocks `n - 75 ..= n - 2`; label B at block `n - 1`.
- **The ring:** `RECENT_SLOTS = 64` (slot index `commit % 64`, ring positions 0–63) and `TIMED_SLOTS = 10` (positions 64–73), `TIMED_EVERY_NS = 30_000_000_000`, `KEEP_FLOOR = 4`.
- **Magics:** label `*b"KURAFS\0L"`, slot `*b"KURAFS\0S"`, node `*b"KRND"`. `FORMAT_VERSION = 1`.
- **Feature flags** (`u64` each): `compat`, `ro_compat`, `incompat`, all 0 in v1, with the masks of known bits `KNOWN_COMPAT = 0`, `KNOWN_RO_COMPAT = 0`, `KNOWN_INCOMPAT = 0`. An unknown `incompat` bit: `OpenError::Unsupported`. An unknown `ro_compat` bit: `Mode::ReadOnly` opens, `Mode::ReadWrite` is `OpenError::Unsupported`.
- **Checksums:** `CSUM_BLAKE3 = 1`; a block's checksum is `blake3::hash` of its bytes as written (all `blocks × BLOCK` bytes).
- **GPT:** `KURA_POOL_TYPE` = GUID `8f3c2a71-5b9e-4d0c-a6e1-4b5552414653` (on disk in GPT's mixed-endian form); `ESP_TYPE` = `c12a7328-f81f-11d2-ba4b-00a0c93ec93b`. Partitions start on a 1 MiB boundary.
- **`BlockPtr`** (96 bytes): `0..8 addr: u64` (logical block; 0 with `blocks` 0 is the null pointer), `8..10 blocks: u16` (1..=32), `10 kind: u8`, `11 level: u8`, `12..20 birth: u64` (commit number), `20 csum_alg: u8`, `21 compress: u8` (0), `22 flags: u8` (0), `23` 0, `24..56 checksum: [u8; 32]`, `56..68 nonce: [u8; 12]` (0), `68..84 tag: [u8; 16]` (0), `84..88 key_id: u32` (0), `88..96` 0. A pointer whose encryption fields (nonce, tag, key id), `compress` or `flags` are not 0 is `Damaged` in v1 (no feature allows them yet).
- **Block kinds:** `KIND_NODE = 1`, `KIND_DATA = 2`, `KIND_BITMAP = 3`.
- **`Key`** (17 bytes): `obj: u64`, `ty: u8`, `off: u64`, ordered by `(obj, ty, off)`.
- **Item types:** volume trees: `TY_INODE = 1` (off 0), `TY_DIR_ENTRY = 2` (off = cookie), `TY_INLINE = 3` (off 0), `TY_EXTENT = 4` (off = the extent's first byte in the file). Pool tree: `TY_VOLUME = 16` (obj = volume id), `TY_VOLUME_NAME = 17` (obj 0, off = cookie of the name), `TY_SPACE = 48` (obj = chunk index, off = bitmap page), `TY_PENDING = 49` (obj = commit freed in, off = sequence), `TY_DEAD_VOLUME = 50` (obj = volume id). Reserved for stage 5, never written in stage 1: `TY_SNAPSHOT = 18`, `TY_BOOKMARK = 19` (spec §22). Chunk tree: `TY_CHUNK = 32` (obj = chunk index), `TY_DEVICE = 33` (obj = device id).
- **Trees:** `CHUNK_TREE = 1`, `POOL_TREE = 2`, a volume's tree `256 + volume id`. Volume ids from 1; `ROOT_OBJ = 1` in every volume.
- **Nodes:** one block. Header 32 bytes: `0..4` magic, `4 level: u8`, `5` 0, `6..8 nitems: u16`, `8..16 tree: u64`, `16..24 birth: u64`, `24..32` 0. A leaf holds item heads (`Key` 17 + value offset `u16` + value length `u16`, 21 bytes) after the header and values packed from the block's end; `VALUE_MAX = 1024`. An interior node holds `(Key, BlockPtr)` pairs (113 bytes), at most `INTERIOR_MAX = 35`. `MAX_HEIGHT = 8`: a deeper tree on disk is `Damaged`.
- **Chunks:** `chunk_blocks = clamp(prev_power_of_two(data_region_blocks / 64), 256, 262_144)`, kept in the label. Logical block = `chunk index × chunk_blocks + offset`; chunk index 0 is never used. Chunk kinds `SYSTEM = 1` (DUP), `META = 2` (DUP), `DATA = 3` (SINGLE); profiles `SINGLE = 1`, `DUP = 2`. The slot's bootstrap array holds at most `BOOTSTRAP_MAX = 8` system chunks.
- **Data:** `INLINE_MAX = 1024` bytes; extents of 1 block or `BIG = 32` blocks; `MAX_FILE = 1 << 44` bytes.
- **Names:** 1..=255 bytes, without `/` or NUL, not `.`, `..` or `.versions`. Volume names: 1..=64 bytes of `[a-z0-9._-]` and `/`, no leading, trailing or doubled `/`.
- **Space:** `margin = max(64, min(data_region_blocks × 3 / 100, 1 << 20))` blocks; `RESERVE_PER_OP = 36` metadata blocks; `COMMIT_RESERVE = 64` blocks; `VOLUME_FREE_PER_COMMIT = 4096` blocks.
- **Types and errors** (in `lib.rs`): `pub struct VolId(pub u64)`, `pub struct ObjId(pub u64)`, `pub enum Mode { ReadOnly, ReadWrite }`, `pub enum ObjKind { File = 1, Dir = 2, Symlink = 3 }`, `pub enum VolumeKind { File = 1, Service = 2, Sealed = 3 }`, `pub struct Owner { pub uid: u32, pub gid: u32, pub mode: u32 }` (mode keeps `0o7777`), `pub enum Error { NotFound, Exists, NotDir, IsDir, NotEmpty, InvalidName, Invalid, NoSpace, ReadOnly, TooBig, Damaged(Damage), Disk(DiskError) }`, `pub struct Damage { pub addr: u64, pub what: DamageKind, pub vol: Option<VolId>, pub obj: Option<ObjId> }`, `pub enum DamageKind { Checksum, Decode, Tree }`, `pub enum OpenError { NotKura, Unsupported, NoSuchRoot, Damaged(Damage), Disk(DiskError) }`, `pub enum Event { Repaired { addr: u64 }, KeepShortened { floor: u32 }, SpaceRebuilt }`.

## Review Focus

Five things a person will meet that no task's main tests aim at; each has its test in the task named.

1. **A file shrunk and grown again** (`set_size` smaller, then larger, or a write past the end after a shrink): the bytes between the old cut and the new end read as zeros, never the old data. Task 7: `shrink_then_grow_reads_zeros`.
2. **A rename that would move a directory inside itself** (`a` → `a/b/a`), a rename onto itself, and a directory renamed over a non-empty one: `Invalid`, a no-op, and `NotEmpty`, each changing nothing. Task 6: `rename_edge_cases`.
3. **Listing a directory while it changes**: every entry present for the whole listing is returned exactly once, whatever is created or removed between pages. Task 6: `read_dir_resumes_while_changing`.
4. **A clock that goes back** between commits (a wrong RTC, a time-zone mistake): commits stay ordered by number, the timed slots by the commit's own recorded time, which never goes back (`max(now_ns, previous)`). Task 5: `clock_going_back_keeps_order`.
5. **A truncated or oversized disk image** (an image copied short, a pool on a disk that grew): opening a short one is `OpenError::Damaged` or `NotKura`, never a panic or a read past the end; a longer one opens with the size its label records. Task 5: `truncated_and_grown_disks`.

---

### Task 1: The crate, disks, the simulated disk and GPT

**Kind:** normal.

**Files:**
- Create: `crates/sumi-kurafs/Cargo.toml`, `crates/sumi-kurafs/src/{lib.rs,disk.rs,sim.rs,gpt.rs,crc32.rs}`, `crates/sumi-kurafs/src/tests/{mod.rs,disk.rs,gpt.rs}`
- Modify: `Cargo.toml` (members, default-members)

**Interfaces:**
- Produces:
  - `pub trait Disk { fn size(&self) -> u64; fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError>; fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError>; fn flush(&mut self) -> Result<(), DiskError>; }` with `off` and `buf.len()` multiples of `SECTOR` (else `DiskError::Unaligned`); `pub enum DiskError { Io, Gone, OutOfRange, Unaligned }`.
  - `pub struct Partition<D: Disk>`: `new(disk: D, start: u64, len: u64) -> Result<Self, DiskError>`, `into_inner(self) -> D`; it is a `Disk` of `len` bytes.
  - `sim::SimDisk` (always compiled; host tests and xtask use it): `new(size: u64)`, `from_image(Vec<u8>)`, `image(&self) -> &[u8]` (the durable bytes), `writes(&self) -> u64`, `arm_cut_after(&mut self, writes: u64)`, `power_cut(&self, rng: &mut Rng) -> SimDisk`, `corrupt(&mut self, off: u64, xor: &[u8])`.
  - `sim::Rng`: xorshift64*, `new(seed: u64)`, `next_u64`, `below(n: u64) -> u64`, `fill(&mut [u8])`.
  - `gpt::find(disk: &mut impl Disk, ty: &[u8; 16]) -> Result<Option<(u64, u64)>, GptError>` (byte start and length of the first partition of that type), `gpt::write_one(disk: &mut impl Disk, ty: &[u8; 16], part_guid: [u8; 16], disk_guid: [u8; 16]) -> Result<(u64, u64), GptError>`; `pub enum GptError { NoGpt, Damaged, Disk(DiskError) }`; `KURA_POOL_TYPE`, `ESP_TYPE`.

**The simulated disk's power cut** (spec §16): writes go to a volatile cache; `flush` makes the cache durable. After `arm_cut_after(k)`, the `(k+1)`-th write and every later call return `DiskError::Gone`. `power_cut` returns the durable image plus a random subset of the cached writes, each applied whole or torn (a random subset of its 512-byte sectors), in random order.

- [ ] **Step 1: Write the failing tests** in `tests/disk.rs` and `tests/gpt.rs`:
  - `flushed_writes_survive_a_cut`: write A, flush, write B, cut with 200 seeds: A is always there; B whole, torn per sector, or absent, and each outcome seen at least once.
  - `armed_cut_stops_the_disk`: `arm_cut_after(2)`; the third write is `Err(Gone)`, as is `flush`.
  - `partition_maps_and_bounds`: a `Partition` at 1 MiB of 4 MiB reads and writes at its own offsets; past its end `OutOfRange`; unaligned `Unaligned`.
  - `gpt_round_trip`: `write_one` on a 64 MiB `SimDisk`, then `find(KURA_POOL_TYPE)` gives start `1 << 20` and the length up to the backup table, and `find(ESP_TYPE)` gives `None`.
  - `gpt_falls_back_to_backup`: zero LBA 1, `find` still finds the partition; damage both headers: `Err(Damaged)`; a disk of zeros: `Err(NoGpt)`; 10 000 random images of 64 KiB: no panic.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs --offline`. Expected: compile failure (nothing exists), then each test FAILs once its item is stubbed.
- [ ] **Step 3: Implement** the crate (`#![no_std]`, `extern crate alloc`, `#[cfg(test)] extern crate std`), the lints of Global Constraints, `Disk`, `Partition`, `sim`, `crc32` (IEEE 802.3, table built at compile time) and `gpt` (protective MBR, primary header at LBA 1, 128 entries of 128 bytes, backup at the disk's end, both CRCs checked; `find` tries primary then backup).
- [ ] **Step 4: Run** `cargo test -p sumi-kurafs --offline`. Expected: PASS. And `cargo clippy -p sumi-kurafs --offline -- -D warnings`: clean.
- [ ] **Step 5: Commit** `feat(kurafs): the crate, disks, a disk that loses power, GPT`.

### Task 2: The on-disk encodings

**Kind:** normal.

**Files:**
- Create: `crates/sumi-kurafs/src/format.rs`, `crates/sumi-kurafs/src/tests/format.rs`

**Interfaces:**
- Consumes: `Disk` (Task 1).
- Produces (all `pub(crate)` unless named in Global Constraints):
  - `BlockPtr` with the fields of Global Constraints, `encode(&self, out: &mut [u8; 96])`, `decode(b: &[u8; 96]) -> Result<BlockPtr, DamageKind>`, `is_null()`.
  - `Key` (`Ord`), `encode`/`decode` (17 bytes).
  - `Label { version: u32, pool_uuid: [u8; 16], pool_blocks: u64, chunk_blocks: u64, created_ns: u64 }`, one block, magic and a BLAKE3 of bytes `0..4064` at `4064..4096`; `encode`/`decode`.
  - `Slot { commit: u64, time_ns: u64, compat: u64, ro_compat: u64, incompat: u64, chunk_root: BlockPtr, pool_root: BlockPtr, bootstrap: Vec<BootstrapChunk>, devices: Vec<DeviceEntry> }`, one block, magic, self-checksum at `4064..4096`; `BootstrapChunk { index: u64, kind: u8, profile: u8, stripes: [u64; 2] }` (physical block of each stripe; the second 0 for SINGLE); `DeviceEntry { id: u32, uuid: [u8; 16], blocks: u64 }` (v1 writes one, room for 8).
  - `NodeHeader` and the leaf/interior layouts as `Node::Leaf(Vec<(Key, Vec<u8>)>)` / `Node::Interior(Vec<(Key, BlockPtr)>)` with `level`, `tree`, `birth`; `Node::encode(&self) -> Result<[u8; BLOCK], Error>` (`TooBig` if it does not fit), `Node::decode(b: &[u8; BLOCK], tree: u64) -> Result<Node, DamageKind>` (wrong magic or tree, unsorted or duplicate keys, overlapping or out-of-block values, interior with 0 entries, `nitems` past the block: all `Decode`).

- [ ] **Step 1: Write the failing tests** in `tests/format.rs`:
  - `pointer_round_trip_and_reserved`: random pointers round-trip byte for byte; a pointer with a nonzero byte at 56, 70, 84, 21 or 22 decodes to `Err(Decode)`.
  - `slot_and_label_checksums`: round-trip; flipping any one bit of the encoded block makes `decode` fail (all 32 768 bit positions for the slot).
  - `node_round_trip`: random leaves (values of 0..=`VALUE_MAX` bytes, as many as fit) and interiors (1..=35 entries) round-trip; `encode` of a leaf that does not fit is `Err(TooBig)`.
  - `decoders_never_panic`: 100 000 random 4 KiB blocks (and random mutations of valid ones) through `Node::decode`, `Slot::decode`, `Label::decode`: no panic, valid results only when the checksum or structure is valid.
- [ ] **Step 2: Run** the tests. Expected: FAIL (missing items).
- [ ] **Step 3: Implement** `format.rs` exactly to the layouts of Global Constraints.
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): on-disk pointers, keys, labels, slots and nodes`.

### Task 3: The block store: chunks, allocation, verified reads

**Kind:** hard (everything above stands on its placement and repair rules).

**Files:**
- Create: `crates/sumi-kurafs/src/{store.rs,chunks.rs,alloc.rs}`, `crates/sumi-kurafs/src/tests/store.rs`

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces (`pub(crate)`):
  - `pub(crate) enum ChunkKind { System = 1, Meta = 2, Data = 3 }` (the chunk kinds of Global Constraints).
  - `ChunkMap`: `BTreeMap<u64, Chunk>` with `Chunk { index, kind, profile, stripes: [u64; 2] }`; `locate(addr: u64, blocks: u16) -> Result<[Option<u64>; 2], DamageKind>` (physical block of each copy; an extent that crosses a chunk's end is `Decode`).
  - `Alloc`: per chunk an in-memory bitmap of allocated blocks plus the set of blocks pending release; `alloc(kind: ChunkKind, blocks: u16, purpose: Purpose) -> Result<u64, Error>` with `enum Purpose { Normal, Freeing }`; `release(addr, blocks, freed_in: u64)` (pending); `make_free(addr, blocks)`; `free_blocks()`, `margin()`.
  - `Store<D: Disk>`: owns the `Disk` (the pool's `Partition`), the `ChunkMap` and `Alloc`; `write_new(kind: ChunkKind, bytes: &[u8], birth: u64, level: u8, block_kind: u8, purpose: Purpose) -> Result<BlockPtr, Error>` (allocates, writes every copy, returns the pointer with its checksum); `read(ptr: &BlockPtr) -> Result<Vec<u8>, Error>` (reads copy 0, verifies; on a mismatch reads copy 1, verifies, rewrites copy 0 with copy 1's bytes and records `Event::Repaired { addr }`; both bad: `Error::Damaged` with `DamageKind::Checksum`); `flush()`; `take_events()`.
  - `new_chunk(kind) -> Result<u64, Error>`: device placement from the free physical extents of the data region (the complement of all chunks' stripes).

**Rules this task pins** (spec §5.2 items 1, 5):
- DUP places stripe 0 in the first half of the data region and stripe 1 in the second half when both halves have room, else any two non-overlapping extents.
- A DATA chunk is refused (`NoSpace`) if afterwards the data region could not hold one more META chunk (`2 × chunk_blocks`).
- `Purpose::Normal` may not take a block that would leave fewer than `margin()` free blocks in the pool (free = unallocated blocks in chunks plus unallocated device room counted in blocks); `Purpose::Freeing` may.
- A chunk left with no allocated and no pending blocks is given back by `return_empty_chunks()` unless it is the only META chunk or the last SYSTEM chunk.

- [ ] **Step 1: Write the failing tests** in `tests/store.rs` (a store on a 64 MiB `SimDisk`, `chunk_blocks` 256):
  - `metadata_is_written_twice_far_apart`: a META block's two copies are on different halves; both hold identical bytes.
  - `bad_copy_is_repaired_from_the_other`: corrupt copy 0 of a META block: `read` returns the original bytes, records `Repaired`, and copy 0 is whole again on the disk.
  - `both_copies_bad_is_damage`: `Err(Damaged(Damage { what: Checksum, .. }))`; a DATA block corrupted: the same error (single copy).
  - `data_never_takes_the_last_meta_room`: fill DATA until `NoSpace`; a META chunk can still be made.
  - `margin_is_for_freeing`: `Normal` allocations stop at `margin()` free; `Freeing` ones go on.
  - `empty_chunks_go_back`: allocate a DATA chunk's blocks, release and make them free, `return_empty_chunks`: the chunk is gone and its device room reused.
  - `locate_refuses_extents_past_a_chunk`.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement** `chunks.rs`, `alloc.rs`, `store.rs` to the rules above.
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): chunk map, allocation and verified, self-repairing reads`.

### Task 4: The copy-on-write B-tree

**Kind:** hard.

**Files:**
- Create: `crates/sumi-kurafs/src/btree.rs`, `crates/sumi-kurafs/src/tests/btree.rs`

**Interfaces:**
- Consumes: `Store` (Task 3), `Node`, `Key`, `BlockPtr` (Task 2).
- Produces (`pub(crate)`): `Tree { id: u64, root: NodeRef }` with `enum NodeRef { Disk(BlockPtr), Dirty(usize) }` and a shared `NodeCache` (dirty nodes in a slab; clean nodes loaded on demand, bounded LRU of `CLEAN_CACHE = 1024` nodes):
  - `get(&mut self, cache, store, key: &Key) -> Result<Option<Vec<u8>>, Error>`
  - `insert(&mut self, cache, store, key: Key, value: &[u8]) -> Result<Option<Vec<u8>>, Error>` (replaces; `value.len() > VALUE_MAX` is `TooBig`)
  - `remove(&mut self, cache, store, key: &Key) -> Result<Option<Vec<u8>>, Error>`
  - `range(&mut self, cache, store, from: &Key, to: &Key, max: usize) -> Result<Vec<(Key, Vec<u8>)>, Error>` (inclusive `from`, exclusive `to`)
  - `write_dirty(&mut self, cache, store, commit: u64, released: &mut Vec<BlockPtr>) -> Result<BlockPtr, Error>`: writes dirty nodes bottom-up into META (or SYSTEM for `CHUNK_TREE`) chunks, sets each parent's pointer with the child's checksum and `birth = commit`, and pushes every replaced clean node's old pointer onto `released`.
  - `walk(&mut self, cache, store, f: &mut dyn FnMut(&BlockPtr, Option<&Node>) -> Result<(), Error>) -> Result<(), Error>` (every reachable pointer, for the check).
- **Rules:** a clean node is copied into the dirty slab on its first change (its old pointer released at `write_dirty`); a leaf splits when an insert does not fit, an interior at 35 entries; after a removal, a node under a quarter full merges with or borrows from a neighbour; the root collapses when it has one child. A child's pointer level must be its parent's level minus 1, its `tree` the tree's id: otherwise `Damaged(Tree)`.

- [ ] **Step 1: Write the failing tests** in `tests/btree.rs` (a store on a `SimDisk`, a model `BTreeMap<Key, Vec<u8>>`):
  - `matches_a_model`: 20 000 random inserts, replaces and removes (values 0..=1024 bytes), `write_dirty` every 500; after each, `range` over everything equals the model, and every node on disk decodes.
  - `cow_never_overwrites_written_nodes`: record the physical blocks of every pointer written; across 50 `write_dirty` rounds, no block in a released pointer's copies is written again before `make_free` (the test owns the store, so it never calls `make_free`): each write's target is new.
  - `released_is_exactly_the_replaced`: after a round, `released` holds exactly the clean nodes changed in it.
  - `wrong_level_or_tree_is_damage`: a hand-built interior pointing at a node of another tree id: `get` is `Damaged(Tree)`.
  - `deep_tree_stays_under_max_height`: 200 000 keys with 1 KiB values: height ≤ 8 and `range` works.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement** `btree.rs`.
- [ ] **Step 4: Run** tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): the copy-on-write B-tree`.

### Task 5: The pool: format, open, commit and the ring of kept roots

**Kind:** hard (K1, K3, K4 live here).

**Files:**
- Create: `crates/sumi-kurafs/src/{pool.rs,ring.rs,space.rs}`, `crates/sumi-kurafs/src/tests/{pool.rs,cut.rs}`

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces (public):
  - `pub struct FormatOptions { pub pool_uuid: [u8; 16], pub device_uuid: [u8; 16], pub now_ns: u64 }`
  - `pub struct Pool<D: Disk>`: `format(disk: D, opts: &FormatOptions) -> Result<Pool<D>, Error>` (the disk is the pool's own range: callers pass a `Partition`), `open(disk: D, mode: Mode) -> Result<Pool<D>, OpenError>`, `open_at(disk: D, commit: u64, mode: Mode) -> Result<Pool<D>, OpenError>`, `kept_roots(&self) -> Vec<RootInfo>` (`pub struct RootInfo { pub commit: u64, pub time_ns: u64 }`), `commit(&mut self, now_ns: u64) -> Result<u64, Error>`, `last_commit(&self) -> u64`, `usage(&self) -> Usage` (`pub struct Usage { pub pool_blocks: u64, pub free_blocks: u64, pub margin_blocks: u64, pub pending_blocks: u64 }`), `take_events(&mut self) -> Vec<Event>`, `into_disk(self) -> D`.

**The commit protocol** (spec §5.3; pins K3):
1. Write the dirty trees (volume trees, then the pool tree with its `TY_SPACE` bitmaps and `TY_PENDING` lists, then the chunk tree) with `birth = commit`.
2. `flush`.
3. Write the slot to ring A then ring B at position `commit % 64`; if `time ≥ newest timed slot's time + TIMED_EVERY_NS` (or no timed slot), also to the timed position `64 + (timed count % 10)`.
4. `flush`. Only now does `commit` return `Ok`.
- `time = max(now_ns, previous commit's time)`.
- **Open** reads both labels (either may be bad), both rings, takes the valid slot with the highest commit, and loads its trees. `open_at` takes the given commit if a valid slot holds it (`NoSuchRoot` otherwise); in `ReadWrite` its next commit is numbered above every valid slot's, so newer roots never win again.
- **Release** (pins K1, K4): blocks replaced in commit N are `TY_PENDING` items of N; they become free once no kept root (valid slot) has a commit below N. Under allocation pressure (a `Normal` allocation that would fail) the pool may invalidate the oldest kept slots down to `KEEP_FLOOR` newest (zeroing them in both rings, then `flush`, before releasing), recording `Event::KeepShortened { floor: 4 }`.
- `space.rs`: per chunk, its allocation bitmap pages as `KIND_BITMAP` blocks (DUP) under `TY_SPACE` items, rewritten in a commit only for chunks whose allocation changed; pending blocks count as allocated in the bitmap.

- [ ] **Step 1: Write the failing tests** in `tests/pool.rs` and `tests/cut.rs`:
  - `format_open_commit_reopen`: format a 64 MiB pool, commit, reopen: `last_commit` and `kept_roots` as written; the second label or ring zeroed: still opens.
  - `clock_going_back_keeps_order` (Review Focus 4): commits at times 100 s, 50 s, 200 s: reopen sees commit order 1, 2, 3 and recorded times 100, 100, 200 s.
  - `truncated_and_grown_disks` (Review Focus 5): the image cut to half: `open` is `Err(Damaged(..))` or `Err(NotKura)`; padded with 16 MiB of zeros: opens, `usage().pool_blocks` unchanged.
  - `unknown_features`: a slot with an unknown `incompat` bit: `Unsupported`; an unknown `ro_compat` bit: `ReadOnly` opens, `ReadWrite` is `Unsupported`.
  - `freed_blocks_wait_for_the_kept_roots`: change one tree item per commit; the blocks replaced in commit N are not written again until 64 later commits **and** 5 minutes of commit time have passed; with commits 1 s apart, release happens at the 300 s mark, not at 64 commits.
  - `rewind_to_a_kept_root`: 70 commits (one item each, 5 s apart); `open_at` every commit still kept: its items equal what that commit wrote; `open_at` a dropped one: `NoSuchRoot`.
  - `pressure_shortens_the_keep`: on a nearly full pool, a write that needs released blocks succeeds after `KeepShortened { floor: 4 }`, and roots older than the 4 newest are no longer offered by `kept_roots`.
  - `cut_between_any_two_writes` (in `cut.rs`; pins K3): a scenario of 6 commits, each inserting 50 items; for every `k` from 0 to the scenario's total writes, run it with `arm_cut_after(k)` and 5 seeds of `power_cut`: the reopened pool equals the model after the last commit that returned `Ok`, or after the one in progress when the cut came; `check` (Task 9 adds it; until then, a full tree walk with checksums) finds nothing damaged.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement** `pool.rs`, `ring.rs`, `space.rs`.
- [ ] **Step 4: Run** tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): format, open, atomic commits and the ring of kept roots`.

### Task 6: Volumes, objects and directories

**Kind:** normal.

**Files:**
- Create: `crates/sumi-kurafs/src/{volume.rs,object.rs,dir.rs}`, `crates/sumi-kurafs/src/tests/{volume.rs,dir.rs}`

**Interfaces:**
- Consumes: `Pool` (Task 5).
- Produces (on `Pool`, public):
  - `create_volume(&mut self, name: &str, uuid: [u8; 16], kind: VolumeKind, root: Owner, now_ns: u64) -> Result<VolId, Error>` (`Exists`, `InvalidName`), `volume(&mut self, name: &str) -> Result<Option<VolId>, Error>`, `volumes(&mut self) -> Result<Vec<VolumeInfo>, Error>` (`pub struct VolumeInfo { pub id: VolId, pub uuid: [u8; 16], pub name: String, pub kind: VolumeKind, pub created_commit: u64 }`), `remove_volume(&mut self, vol: VolId) -> Result<(), Error>`.
  - `lookup(vol, dir: ObjId, name: &[u8]) -> Result<Option<ObjId>, Error>`, `create(vol, dir, name, kind: ObjKind, owner: Owner, now_ns) -> Result<ObjId, Error>` (`File` or `Dir`; `Symlink` is `Invalid` in stage 1), `stat(vol, obj) -> Result<Stat, Error>` (`pub struct Stat { pub kind: ObjKind, pub size: u64, pub nlink: u32, pub uid: u32, pub gid: u32, pub mode: u32, pub mtime_ns: u64, pub ctime_ns: u64, pub btime_ns: u64 }`), `unlink(vol, dir, name, now_ns)`, `rename(vol, from_dir, from_name, to_dir, to_name, now_ns)`, `set_mode(vol, obj, mode, now_ns)`, `set_owner(vol, obj, uid, gid, now_ns)`, `set_mtime(vol, obj, mtime_ns: u64, now_ns)` (spec §21.4: 7.6's `SET_TIMES`; sets `mtime`, and `ctime` to `now_ns`), `read_dir(vol, dir, start: u64, max: usize) -> Result<DirPage, Error>` (`pub struct DirPage { pub entries: Vec<DirEntry>, pub next: Option<u64> }`, `pub struct DirEntry { pub name: Vec<u8>, pub obj: ObjId, pub kind: ObjKind, pub cookie: u64 }`).
- **The `TY_VOLUME` value:** name (u8 length + bytes), `uuid [u8; 16]` (given by the caller: `create_volume` takes it as an argument, spec §22), kind `u8`, root `BlockPtr` of its tree, `created_commit u64`, `next_obj u64`, `limit u64` (0), `reserve u64` (0), `newest_snapshot u64` (0), `flags u64` (0), `key_slot [u8; 128]` (0): the later stages' room.
- **The `TY_INODE` value** (spec §5.4): kind `u8`, `nlink u32`, `uid u32`, `gid u32`, `mode u32`, `size u64`, `mtime_ns`, `ctime_ns`, `btime_ns` (`u64` each), `key_id u32` (0), `flags u32` (bit 0 `NO_BACKUP`, spec §22; nothing sets it in stage 1; unknown bits are kept as read), 28 reserved bytes (0). No access time (spec §5.2 item 13).
- **Cookies:** `h` = the first 8 bytes of `blake3::hash(name)` as `u64`; an entry's key `off = (h & !0xFF) | i` for the smallest free `i` in 0..=255 (all taken: `NoSpace`); `read_dir` returns entries with `cookie ≥ start` in key order and `next = last cookie + 1` (`None` at the end or on overflow). A `#[cfg(test)]` hook replaces the hash to force collisions.
- **Rules:** `nlink` is 1 for a file and `2 + subdirectories` for a directory; `unlink` of a non-empty directory is `NotEmpty`; `rename` replaces a file by a file, a directory by an empty directory (`NotEmpty` otherwise), refuses a file over a directory (`IsDir`) and a directory over a file (`NotDir`), refuses moving a directory into itself or below it (`Invalid`), and renaming a name onto itself changes nothing. Times follow Unix: a change to a directory's names sets its `mtime` and `ctime`; a rename sets the moved object's `ctime`; `set_mode` and `set_owner` set `ctime`. Freed objects' items and blocks are released by Task 5's rule.
- **Service volumes** (spec §21.2): a block of a `VolumeKind::Service` volume is overwritten with zeros (every copy) when it is released, before it becomes free; its `TY_PENDING` entry carries a wipe flag for that.
- **`remove_volume`** moves the volume's item to `TY_DEAD_VOLUME`, removes its name, and each later commit releases at most `VOLUME_FREE_PER_COMMIT` of its blocks (as `Purpose::Freeing`) until none are left (spec §5.2 item 11).

- [ ] **Step 1: Write the failing tests** in `tests/volume.rs` and `tests/dir.rs`:
  - `volumes_round_trip`: create `sys`, `home/jeff`, `service/accountd`; reopen: listed with kinds and the uuids given; a second `home/jeff`: `Exists`; names `Home`, `/x`, `a//b`, `x/`: `InvalidName`.
  - `tree_matches_a_model`: 5 000 random creates, unlinks, renames, mode and owner changes in nested directories, with commits and reopens: every directory's `read_dir` equals the model, `stat` kinds, owners, modes and `nlink` equal it.
  - `names_are_checked`: `.`, `..`, `.versions`, `a/b`, `"a\0"`, 256 bytes: `InvalidName`; 255 bytes and non-UTF-8 bytes: allowed.
  - `rename_edge_cases` (Review Focus 2).
  - `collisions_get_distinct_cookies`: with the hook mapping every name to one hash, 256 names get cookies `h|0..=255`, all looked up correctly, the 257th is `NoSpace`.
  - `read_dir_resumes_while_changing` (Review Focus 3): list 1 000 entries in pages of 37 while creating and removing others between pages: every entry present throughout is seen exactly once.
  - `service_blocks_are_zeroed_on_release`: write a file in a `Service` volume, rewrite it, commit past the release wait: every physical block that held the old bytes reads as zeros on the `SimDisk` image; a `File` volume's released blocks are not written.
  - `set_mtime_sets_mtime_and_ctime`: `stat` after `set_mtime(vol, obj, 5, 9)` shows `mtime_ns` 5 and `ctime_ns` 9.
  - `removed_volume_frees_in_the_background`: a volume holding 40 000 blocks is removed; each commit releases at most 4 096; with commits 10 s apart, once the release wait (Task 5) has passed, `usage().free_blocks` is back to its value before the volume was made.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement** `volume.rs`, `object.rs`, `dir.rs`.
- [ ] **Step 4: Run** tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): volumes, objects and directories`.

### Task 7: File data

**Kind:** normal.

**Files:**
- Create: `crates/sumi-kurafs/src/data.rs`, `crates/sumi-kurafs/src/tests/data.rs`

**Interfaces:**
- Consumes: Tasks 5–6.
- Produces (on `Pool`, public): `read(vol, obj, offset: u64, buf: &mut [u8]) -> Result<usize, Error>` (0 at or past the end; `IsDir` on a directory), `write(vol, obj, offset, data: &[u8], now_ns) -> Result<usize, Error>` (all or nothing; `TooBig` past `MAX_FILE`), `set_size(vol, obj, size, now_ns) -> Result<(), Error>`.
- **Dirty data** stays in memory as 4 KiB pages until the commit; reads see it.
- **Inline:** a file whose size is at most `INLINE_MAX` and that has no extent keeps its bytes in `TY_INLINE`; growing past it moves them to an extent at the next commit.
- **The extent rule at a commit** (spec §5.2 item 12; an algorithm the tests do not fix):
  ```
  for each 32-block window (128 KiB-aligned) of a dirty file:
      if every one of its 32 pages is dirty or past the old end:
          write one BIG extent for the window (removing the extents it replaces)
      else for each dirty page:
          if a BIG extent covers it: read that extent, apply every dirty page of the window,
              write it again as one BIG extent
          else: write a 1-block extent for the page
  ```
  A page wholly past the size after a shrink is never written; the page that holds the new end is written with zeros after the end (Review Focus 1). Holes (no extent) read as zeros and take no space.

- [ ] **Step 1: Write the failing tests** in `tests/data.rs` (model: `BTreeMap<(vol, obj), Vec<u8>>`):
  - `data_matches_a_model`: 3 000 random writes (0 to 300 KiB, random offsets up to 8 MiB), `set_size` and reads across 20 files, with commits and reopens: every read equals the model.
  - `small_files_live_inline`: a 1 000-byte file takes no DATA block; at 1 025 bytes, after the commit, one 1-block extent and no `TY_INLINE` item.
  - `sequential_writes_make_big_extents`: 1 MiB written in 4 KiB steps, one commit: 8 BIG extents; one page rewritten later, one commit: still 8 BIG extents (read-modify-write), the old one released.
  - `sparse_files_take_no_space`: a byte at 1 GiB: `stat().size` 1 GiB + 1, one 1-block extent, reads before it are zeros.
  - `shrink_then_grow_reads_zeros` (Review Focus 1): write 10 000 bytes of `0xAB`, `set_size(5)`, commit, `set_size(10 000)`: bytes 5..10 000 read 0; the same with a write at 9 000 instead of the second `set_size`.
  - `writes_are_all_or_nothing`: a write that would pass `MAX_FILE` changes nothing.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement** `data.rs`.
- [ ] **Step 4: Run** tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): file data with inline files and big and small extents`.

### Task 8: Space: reservations, a full pool, freeing always works

**Kind:** normal (K7 lives here).

**Files:**
- Modify: `crates/sumi-kurafs/src/{pool.rs,alloc.rs,data.rs,dir.rs,volume.rs}`
- Create: `crates/sumi-kurafs/src/tests/space.rs`

**Interfaces:**
- Consumes: Tasks 3–7.
- Produces: no new public calls; every mutating call now reserves before it changes anything and answers `NoSpace` with nothing changed.
- **The rule:** each mutating call reserves `RESERVE_PER_OP` metadata blocks plus the data blocks its pages may need (each new dirty page 1 block, or `BIG` for a page inside a BIG extent); the first mutating call after a commit also reserves `COMMIT_RESERVE`. `unlink`, `set_size` to a smaller size, `rename` over an existing name and `remove_volume` reserve as `Purpose::Freeing`; everything else as `Normal`. A commit releases what it did not use. So a commit never meets `NoSpace` halfway.

- [ ] **Step 1: Write the failing tests** in `tests/space.rs` (a 32 MiB pool):
  - `full_pool_still_frees` (K7): fill with files until `write` is `NoSpace`; commit succeeds; `unlink` of one file succeeds; commit succeeds; reopen: the file is gone and, after the release rule's wait, its space is free again.
  - `no_space_changes_nothing`: the `write` answered `NoSpace` left the file's bytes and size as before.
  - `commit_never_runs_out`: 2 000 random operations on a nearly full pool with a commit every 20: no commit ever returns `NoSpace`.
  - `margin_matches_the_spec`: `usage().margin_blocks` for 32 MiB, 8 GiB (computed, no disk) and 200 GiB pools equals `max(64, min(3 %, 1 << 20))`.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement** the reservations.
- [ ] **Step 4: Run** tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): reservations; a full pool still frees`.

### Task 9: The check

**Kind:** normal (K2 is proved here).

**Files:**
- Create: `crates/sumi-kurafs/src/check.rs`, `crates/sumi-kurafs/src/tests/check.rs`

**Interfaces:**
- Consumes: Tasks 3–8.
- Produces (public): `Pool::rebuild_space(&mut self) -> Result<(), Error>` (`ReadOnly` in read-only mode: replaces every bitmap with the one recomputed from the kept roots and pending lists, committed at the next commit), and `Pool::check(&mut self) -> Result<CheckReport, Error>` with `pub struct CheckReport { pub blocks_verified: u64, pub repaired: Vec<u64>, pub damaged: Vec<DamagedItem>, pub free_recorded: u64, pub free_recomputed: u64, pub leaked: u64, pub doubly_used: u64 }`, `pub struct DamagedItem { pub volume: String, pub path: Option<Vec<u8>>, pub obj: Option<ObjId>, pub what: DamageKind }`, and `CheckReport::is_clean(&self) -> bool` (nothing damaged, `leaked == 0`, `doubly_used == 0`, `free_recorded == free_recomputed`).
- **What it does** (spec §5.2 item 2, §8.1): from the newest root, reads every reachable block (repairing metadata from its second copy as `read` does); walks each volume's directories from `ROOT_OBJ` so a damaged object is named by its path where one leads to it; recomputes allocation from everything reachable from **every kept root** plus the pending lists and compares it with the bitmaps: a block marked allocated that nothing reaches is `leaked`, one reached twice by live objects or marked free while reached is `doubly_used`. Damage below a damaged node is reported once, at the node.
- **Free space is a cache** (spec §5.2 item 2): `open` in `ReadWrite` that finds a bitmap block unreadable (both copies bad) rebuilds every bitmap from the trees instead of failing, and records `Event::SpaceRebuilt`; in `ReadOnly` it opens without bitmaps (nothing is allocated).

- [ ] **Step 1: Write the failing tests** in `tests/check.rs`:
  - `fresh_and_busy_pools_are_clean`: after Task 6's and Task 7's model runs, `is_clean()`.
  - `metadata_damage_is_repaired`: corrupt one copy of 20 random node blocks: `repaired` lists them, `is_clean()`, and a second check repairs nothing.
  - `data_damage_names_the_file`: corrupt the data block of `/home-like/a/b.txt`: `damaged` holds exactly that path with `Checksum`; every other file reads; reading `b.txt`'s damaged range is `Damaged`, its other ranges read.
  - `both_copies_bad_names_what_is_below`: corrupt both copies of a leaf of a volume tree: the report names the volume and the paths it can, `is_clean()` is false, the rest of the volume reads.
  - `a_bitmap_lie_is_found`: flip one bit of a bitmap block (re-checksummed by the test so it reads as valid): `leaked` or `doubly_used` is 1; after `rebuild_space` and a commit, `is_clean()`.
  - `unreadable_bitmaps_are_rebuilt`: corrupt both copies of a bitmap block: `open(ReadWrite)` succeeds with `SpaceRebuilt`; `check().is_clean()`; `open(ReadOnly)` also succeeds.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement** `check.rs`, and switch Task 5's `cut_between_any_two_writes` to `check().is_clean()`.
- [ ] **Step 4: Run** tests and clippy. Expected: PASS, clean.
- [ ] **Step 5: Commit** `feat(kurafs): the check: verify everything, name what is damaged`.

### Task 10: Crash and damage soaks; invariants; the close

**Kind:** normal.

**Files:**
- Create: `crates/sumi-kurafs/src/tests/soak.rs`
- Modify: `docs/invariants.md` (a new section "Kura (phase 10)"), `docs/superpowers/plans/2026-12-12-sumi-phase10-stage1-kurafs-library.md` (a "Minors left" list at its end)

**Interfaces:**
- Consumes: everything.
- Produces: the soaks and the invariant entries.

- [ ] **Step 1: Write the soaks** in `tests/soak.rs`:
  - `random_ops_with_power_cuts` (default 40 iterations; `#[ignore]` twin `random_ops_with_power_cuts_long` with `KURAFS_ITERS`, default 2 000): per seed, a random sequence of every public operation of Tasks 5–8 on a 64 MiB pool with a model; a cut armed at a random write; reopen and compare with the model at the last finished commit or the one in progress; `check().is_clean()`; then continue on the reopened pool. A failure prints the seed.
  - `damaged_images_never_panic` (default 300; `#[ignore]` twin with `KURAFS_ITERS`, default 50 000): take a busy pool's image, damage it (random bytes, random whole blocks, zeroed ranges, a copy of another block), then `open` (both modes) and, if it opens, `check`, list every volume and directory and read every file, all inside `std::panic::catch_unwind`: no panic; every error is an `Err`. Also pure random images of 32 MiB.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs --offline` (under 60 s) and `cargo test -p sumi-kurafs --offline --release -- --ignored` once; quote both results. Any failure is fixed in the task that owns the code, with its own regression test, before this task closes.
- [ ] **Step 3: Write** `docs/invariants.md` § "Kura (phase 10)": K1, K2, K3, K4, K7 and K8 as spec §17 words them (K1 with its two exceptions), each self-contained with *Why*, *Where* (functions of this crate) and *Checked by* (the tests above, by name). K5, K6 and K9 are written by the stages that build them.
- [ ] **Step 4: Write** the "Minors left" list (every Minor review finding not fixed) at this plan's end.
- [ ] **Step 5: Commit** `test(kurafs): power-cut and damage soaks; invariants K1–K4, K7, K8`.

## Rulings made during the build

The controller's rulings, R1 to R28, as the ledger recorded them (`.superpowers/sdd/2026-12-12-sumi-phase10-stage1-kurafs-library/progress.md`, which is not in the repository). Each says what was decided, why, and what it costs if it is wrong. docs/invariants.md §16 and spec §23 name them.

- **R1.** Task 1 defines in lib.rs every type of the Global Constraints' "Types and errors" line, even those first used later. *Why:* later tasks need them and Task 1 creates lib.rs. *Cost:* a few unused-type warnings to allow.
- **R2.** Task 6 may extend `Alloc::release` and the `TY_PENDING` value with a wipe flag. *Why:* the plan puts the wipe rule in Task 6. *Cost:* none.
- **R3.** Task 9 may modify pool.rs, space.rs and tests/cut.rs. *Why:* its own steps require it. *Cost:* none.
- **R4.** Task 6 tests the service wipe with tree-node blocks and the basics of `remove_volume`; Task 7 carries the wipe of file data and the background freeing of a removed volume (free blocks equal within 64). *Why:* Task 6 runs before file data exists. *Cost:* the wipe of data blocks is tested one task later.
- **R5.** BLAKE3 is built at `opt-level = 3` in debug; where a test's plan count would push the default run past 60 s, the default runs a smaller count and an `#[ignore]` `_long` twin keeps the plan's. *Why:* unoptimised BLAKE3 makes every test slow. *Cost:* the default run covers less; the ignored run at the close covers the plan's counts.
- **R6.** The next timed position is the one after the newest valid timed slot's position, 64 when there is none; no count is stored. *Why:* the slot has no count field. *Cost:* none.
- **R7.** `a_bitmap_lie_is_found` may flip a bit of a chunk's in-memory bitmap through a test hook, so the next commit writes the lie with valid checksums. *Why:* re-checksumming by hand means rewriting the parent chain up to the slot. *Cost:* the lie enters through the pool, not as raw bytes.
- **R8.** The whole default `cargo test -p sumi-kurafs --offline` stays under 60 s in debug; each task reports its time. *Why:* the suite must stay cheap to run. *Cost:* none.
- **R9.** A read whose every copy failed with a disk error is `Error::Disk`, not damage; any copy that read but mismatched makes it `Damaged(Checksum)`; a bitmap page that does not read for either reason is rebuilt, and `Disk(Gone)` fails the open. *Why:* a disk error is not corruption, and mixed cases still give `Damaged`. *Cost:* one match arm.
- **R10.** The `dead_code` allows on the store and tree modules stay until Task 5's pool reaches them, and Task 5 removes them. *Why:* nothing public reaches them before the pool. *Cost:* none.
- **R11.** A timed slot is written over the oldest timed position only when the commit's time is at least the newest timed root's plus 30 s and either fewer than 10 timed roots exist or the second-oldest is at least 300 s older; so the oldest kept root is always 5 minutes old once the pool is, and a freed block waits at least 64 commits and 300 s. *Why:* spec §5.2.3's "64 commits and 5 minutes" is the owner's and the ring is only the means; the wait is a property of the ring's reach. *Cost:* the spec's "a root every 30 s" becomes "at least 30 s apart, oldest at least 5 minutes" (spec §23).
- **R12.** A ring position that reads `Io` in both rings counts as a kept root of commit 0, holding every release, until a commit's slot overwrites it in both rings. *Why:* K1 must hold whatever the disk returns. *Cost:* release may stall until the position is written again (at most 64 commits, or one timed rotation).
- **R13.** "64 commits" counts from the last root that reaches the blocks: blocks freed in `N` are released at `(N − 1) + 64`. *Why:* 64 recent slots cannot hold more. *Cost:* none.
- **R14.** Keep shortening and a read-write rewind also zero every blind position in both rings and flush; a position whose zero write succeeds is no longer blind, and one whose write fails keeps its hold. *Why:* R12 must not turn a full pool into a failed one (K7). *Cost:* one more zero write per blind position.
- **R15.** A service volume's blocks written by a commit that never became durable are free afterwards and not zeroed, until encryption (v2). *Why:* only encryption closes a raw read of the disk, and tracking uncommitted writes across a crash needs a log. *Cost:* a crash can leave a never-committed service write readable on the raw disk until the block is reused.
- **R16.** A 128 KiB window becomes one BIG extent only when all 32 of its pages are dirty. *Why:* the brief's own tests contradicted "or past the old end", and spec §5.2.12 wants no space spent on holes. *Cost:* a file appended slowly across commits stays in 1-block extents.
- **R17.** `removed_volume_frees_in_the_background` compares free plus pending blocks, within 64, not free blocks alone. *Why:* every commit's replaced metadata is pending for the wait; the check's `leaked == 0` catches real leaks. *Cost:* none.
- **R18.** A `Normal` reservation refused for room of a kind while blocks of that kind are pending raises a pressure flag, and the next commit, once durable, shortens the keep to `KEEP_FLOOR` (logged); the refused call is `NoSpace` with nothing changed. *Why:* spec K4's floor of 4 is the answer to pending pressure, and without it a 32 MiB pool under churn refused 685 of 686 writes. *Cost:* small pools under churn drop history to 4 commits more often.
- **R19 (amended).** K7 covers `unlink`, `rename` over a name, `set_size` to 0 (inline included) or to an extent's edge, and `remove_volume`; any other cut may be `NoSpace` with nothing changed. *Why:* a copy-on-write cut inside a block must write a block, and the per-page reservation keeps the end page reserved. *Cost:* shrinking (not emptying) a file on a pool with no data room fails.
- **R20.** Bitmap pages are a cache, never damage: the check never lists one, older roots' pages are reached unread, and read-only, a chunk whose bitmap did not read is left out of the comparison. *Why:* spec §5.2 item 2; reporting damage after a self-healed event sends the owner hunting. *Cost:* a bad bitmap page shows only as the open's event.
- **R21.** `DamageKind::Unreadable` names a block whose every copy failed with a disk error, instead of `Checksum`. *Why:* R9; the owner should tell a bad sector from bad bytes. *Cost:* one enum variant.
- **R22 (narrowed by R25).** A rebuild of free space treats the blocks below a node whose every copy is bad as free. *Why:* a pointer that cannot be read cannot protect its block. *Cost:* data below doubly damaged metadata is lost to any later forensic scan once reused.
- **R23.** The cut tests assert a clean check, an empty `repaired` and no `Event::Repaired` at the open. *Why:* an honest cut image needs no repair, and `is_clean` alone ignores repairs. *Cost:* none.
- **R24.** The reservations of the check, `rebuild_space` and open's rebuild never raise R18's pressure. *Why:* a check must never cost kept roots. *Cost:* none; a refused rebuild reservation is reported, not acted on.
- **R25.** A rebuild frees the blocks below a node only when the node is damage (`Checksum`, `Decode` or `Tree`); a node or kept slot that reads `Unreadable` makes `rebuild_space` refuse with `Disk(Io)`, nothing changed; open's rebuild replaces only the bitmaps of the chunks whose page did not read, and holds them fully used (`Event::SpaceHeld`) if its walk met `Unreadable`; a kept slot that reads `Io` is `Unreadable`, not `Checksum`. *Why:* the final review reproduced live data lost to a transient read error. *Cost:* a chunk can stay unusable until its disk reads again.
- **R26.** The steps after a commit's slot is durable (the release, a wipe write or its flush, a keep shortening's slot zeroing) never fail the commit or the pool: each failed step is an `Event` and is retried at the next commit or open, and a shortening that did not reach the disk releases nothing; a failed pool answers `Error::Failed`, and `Pool::is_failed` tells. *Why:* `kurafsd` must not report a durable sync as failed, must tell "reopen" from "bad request", and one bad sector must not block a read-write mount. *Cost:* one enum variant; a stuck extent stays pending (`usage().pending_blocks`).
- **R27.** The dead-volume walk skips a pointer it cannot release (pending already, not allocated, wrong chunk kind, reached twice), records `Event::DeadSkipped`, and always moves its cursor. *Why:* K8; a crafted image must not stop every later commit. *Cost:* a damaged dead tree may leak blocks until a rebuild.
- **R28.** The format items stay public for the `kura` tool and diagnostics, documented in lib.rs as not a stable API. *Why:* the surface is settled when the kura tool is designed. *Cost:* a wider surface to keep or break later.

## Minors left

Every review finding the ledger marked `minor (deferred)` or carried, grouped by the final review's triage: what the close fixed, what must be done before `kurafsd` mounts real or removable disks (stage 2), and the follow-ups. Numbers 1–72 are those of Task 10's list (grouped there by the task whose review found them); 73–84 are Task 10's own review's deferred minors; 85–90 come from the final review and its fix wave. Line numbers are the ones the ledger recorded, and the code may have moved since. 90 items: 16 fixed, 19 for stage 2, 55 follow-ups.

### Fixed in the close

10. format.rs's items stay public for the `kura` tool and diagnostics, and lib.rs now says they are not a stable API (R28).
14. A read-only pool repairs in memory only (`Store::set_read_only`, done in Task 5 and confirmed by the final review).
22. btree.rs's `walk` loses a damaged node's `DamageKind`, but the check has its own walk that names it (confirmed by the final review).
27. The next commit number is now checked for overflow before step 1, not after the slot is durable (R26's change to `commit_as`).
28. A DATA chunk with no `TY_SPACE` pages is now a chunk whose bitmap did not read (rebuilt read-write, left out read-only), not an empty one (M-1, `a_data_chunk_without_pages_is_not_free`).
29. `changed()` fails the pool on every error but `TooBig`, and every caller validates first (confirmed by the final review).
37. The value layouts, the rewind numbering and §5.2.3's wording as R11 has it are now in spec §23.
38. A failed wipe write or flush keeps its extent pending and frees the rest, and never fails a commit or an open (R26, `a_wipe_that_fails_at_commit_stays_pending`, `a_wipe_that_fails_at_open_never_fails_it`).
66. A kept slot that reads `Io` is now `Unreadable`, nothing counts as leaked for its root, and `rebuild_space` refuses (R25, `an_unreadable_kept_slot_is_not_corrupt`).
73. K1's *Checked by* no longer says `an_unreadable_slot_holds_every_release` reads every kept root back.
74. Invariants §16 now points to this plan's "Rulings made during the build" and states what it took from Task 10's report.
75. K-S1 now names the blocks a rebuild frees without zeroing them, with a cross-reference to K1.
76. K1 now says the check reads every copy of every block a kept root reaches except older roots' bitmap pages (R20).
77. K4 now words R18's trigger as the code does.
79. K-S1 no longer claims the soak's cuts land in the wipe's writes.
84. The open gaps now list R15's exception and the limits still checked only by reading.

### Stage 2: before kurafsd mounts real or removable disks

Stage 2 (plan: docs/superpowers/plans/2026-12-13-sumi-phase10-stage2-kura-disk.md) fixed 17 of these 20 items, each marked below; 55 and 58 moved to stage 3, and 70 waits for small hardware.

23. R27 stops a hostile tree with two pointers to one node from failing every commit, but the check's report of a block reached twice in one root is still untested (see 64). *(fixed in stage 2, Task A6)*
31. A forward jump of the clock freezes the recorded time and stalls release until the clock catches up or pressure comes (written in spec §23, not changed). *(fixed in stage 2, Task A2)*
35. With 10 timed roots, a backward jump of the clock stops timed writes until the clock catches up. *(fixed in stage 2, Task A2)*
40. A transient `Io` on a dead volume's node leaks the node's children for good, where the walk could retry it at the next commit. *(fixed in stage 2, Task A4)*
41. The dead walk's leak path is untested, since the test damages a leaf, not an interior node. *(fixed in stage 2, Task A4)*
42. `create` trusts `next_obj`, so a damaged counter overwrites an inode instead of answering `Damaged`. *(fixed in stage 2, Task A5)*
44. The `TY_VOLUME` item of obj 0 (the volume id counter, another layout) must be known to the kura tool and the check. *(fixed in stage 2, Task A5)*
47. `free_data` still skips extents `releasable` refuses without a word on the live path (the dead walk now records `DeadSkipped`). *(fixed in stage 2, Task A5)*
55. `kurafsd` must commit and retry once on `NoSpace`, and commit at least once per batch that `RESERVE_PER_OP` limits (about 190 `Normal` calls on 64 MiB). *(moved to stage 3)*
56. A commit with no changes rewrites about 4 metadata blocks, which are then held for 64 commits. *(fixed in stage 2, Task A3)*
57. Bitmap rewrites after a release, above all after an R18 shortening, are not reserved and rest on the margin. *(fixed in stage 2, Task A3)*
58. A retry can be refused while concurrent callers' reservations hold the room, with no pressure raised, which kurafsd must know. *(moved to stage 3)*
64. Four `doubly_used` detectors are verified by reading only: two pointers in one root, one address with two checksums in two roots, a block in two pending lists, and a block pending under `N` that a root at or after `N` reaches. *(fixed in stage 2, Task A6)*
65. Open's rebuild reserves before `release_kept`, so its reservation can fail where the release would have made room. *(fixed in stage 2, Task A3)*
70. The check's memory grows with the filesystem (every leaf cloned, one `seen` entry per extent), so small hardware needs a streaming check. *(waits for small hardware)*
85. `ChunkMap::insert` scans every chunk, so open is quadratic in the number of chunks (M-4). *(fixed in stage 2, Task A7)*
86. K8 does not cover slice indexing (about 260 sites): enable `clippy::indexing_slicing` for the decoders, or add a whole-pool fuzz target (M-5). *(fixed in stage 2, Task A8)*
87. `named_tree` repeats `Volumes::load`'s checks, `releasable` repeats `release`'s predicate, and `free_data` skips silently (M-6). *(fixed in stage 2, Task A5)*
88. A hostile dead tree that points at a live block of another tree still has that block released, since R27 skips only what cannot be released. *(fixed in stage 2, Task A4)*
91. A ring sector that refuses writes fails every commit whose recent slot lands on it, and a reopen numbers the next commit the same, so one bad ring sector blocks read-write use (found by the fix wave's re-review, outside its diff). *(fixed in stage 2, Task A1)*

### Follow-ups

1. `reads_see_the_cache_and_a_cut_disk_is_fresh` arms the disk after `power_cut`, so "a cut disk comes back unarmed" is not tested.
2. A gpt.rs comment gives the entry table's cap as 128 KiB, where entries of up to 512 bytes make it 512 KiB.
3. `gpt::find` answers `Damaged`, not `NoGpt`, for a plain MBR disk, which its doc line should say.
4. The GPT header's `entries_lba` is not checked against `first_usable` (harmless).
5. `SimDisk::new` maps a size over `usize` to a 0-byte disk (32-bit hosts only).
6. `blake3` pulls `cc`, `shlex` and `find-msvc-tools` into Cargo.lock although the `pure` feature compiles no C.
7. `power_cut` does unchecked `usize` arithmetic on values range-checked at write time, which should be documented.
8. format.rs's `rd16`, `rd32` and `rd64` return zeros and `put` drops the write out of bounds (every call site is in bounds), and the readers are near-duplicates.
9. `Node::encode` and `Slot::encode` accept pointers `BlockPtr::decode` would refuse (null, or `blocks` 0 or above 32).
11. The format fuzz's XOR mutations can cancel out, so it should assert that the block changed.
12. The fuzz's `check_node_valid` cannot re-check leaf value offsets (`node_structure_is_checked` covers them).
13. `BlockPtr::is_null` means `addr == 0 && blocks == 0`, not "all zero", which should be documented.
15. A DATA refusal is judged only at the chosen position, which is conservative given the off-grid free extents loaded from disk.
16. alloc.rs maps an internal insert refusal to `NoSpace`, hiding a bug where `Invalid` would be clearer.
17. The return-empty-chunks test ignores `second` instead of asserting which META chunk went back.
18. btree.rs's height docs are off by one ("never made" should be "never exceeded"), and the test name with them.
19. btree.rs's merge silently skips removing the parent entry if its guard fails, where it should return `Invalid`.
20. The B-tree range edge cases (`max` 0, `from == to`, `from > to`, `to` an existing key) are hit only by chance.
21. No B-tree test fails `write_dirty` part way and retries (the cut tests cover it).
24. The cut test never cuts at a flush itself, though the soak now cuts a random number of writes after one.
25. The cut test has no steady-state case, though the soak now cuts at commits 66 to 75 as well.
26. No test checks that a read-only pool writes nothing (a bad first copy, zero writes, no `Repaired`).
30. A stale ring copy left by a cut holds back release (safe), which a read-write open could rewrite.
32. The cut test's `_long` twin ignores `KURAFS_SEED`.
33. `retire_value` and `open_err` report `Damaged { addr: 0 }`.
34. `shorten_keep` records `KeepShortened` when only blind positions exist, even if every zero write was refused.
36. An unreadable newest slot at open makes the pool stand on an older root, and R14's zeroing can then destroy that newest slot.
39. The rename cycle check costs as much as the moved subtree and scans files too, where it could skip directories with `nlink` 2.
43. In `rename`, damage to from's `nlink` is labelled with `to_dir`, and `nlink` overflow is `Invalid` in `create` but `Damaged` in `rename`.
45. The Task 6 report misstated the pool size, and the 257th rename's `NoSpace` is untested.
46. The soak's cuts reach the wipe on service volumes, but only the pool is checked afterwards, not that the zeros landed.
48. A data `Decode` damage carries `addr` 0, because `vrange` hides the leaf's address.
49. One undecodable item fails reads and writes of its whole 128 KiB window.
50. A damaged inline value longer than the file, or extents past its size, survive a grow instead of being `Damaged`.
51. The cut sweep runs after the first change, so a damaged leaf there fails the pool.
52. A damaged BIG extent at read-modify-write is untested (only a 1-block one is).
53. The default data model runs 3 000 operations (about 1 710 writes) where the plan said 3 000 writes, which would fit.
54. `stage_end` duplicates `stage_write`'s sequence.
59. alloc.rs's header describes `Normal` allocations failing at the margin, which is now test-only.
60. Metadata pressure counts SYSTEM pending blocks (`pending_in(Meta)`).
61. `count_extents` reads every extent twice on `unlink` and on a rename over a name.
62. The churn's `Op::Scratch` discards `p.write`'s result instead of asserting `Ok` or `NoSpace`.
63. No test sets the size to a window's edge on a data-full pool (the logic holds by reading).
67. A bad copy whose read-write rewrite fails (other than `Gone`) is in neither `repaired` nor `damaged`.
68. `space_rebuilt` means two things, and after `rewrite_pages` later checks skip every newest bitmap page.
69. Open's rebuild reservation failing and `Disk(Gone)` on a bitmap page failing the open are untested.
71. `unreadable_is_not_corrupt` has leftovers: a `fail_reads` after its last use and `let _ = (files, files2)`.
72. tests/cut.rs's header has a comment line over 100 columns.
78. The soak's K7 assertion (a freeing call refused again after a commit) is never reached by a freeing call, so K7's *Checked by* no longer cites it.
80. The damage soak asserts read-only coverage only, so its read-write branch could silently never run.
81. The damage soak's coverage assert fails a one-image replay (`KURAFS_SEED=50 KURAFS_ITERS=1`) and needs the iterations guard.
82. The soak's `call` cannot catch a `NoSpace` answered before the rules' refusal, and should be passed what it wants.
83. The soak duplicates `whole()` and `env_u64` from tests/cut.rs.
89. The check still counts the blocks below an unreadable node as leaked (R25 suppresses that only for an unreadable kept slot).
90. Nothing retries a held chunk's rebuild within a session but `rebuild_space`, so its due extents stay pending until then or the next open.
92. `check()`'s doc still says a failed pool answers `Invalid`; it answers `Failed` (check.rs:820).
93. `CheckReport`'s field docs are stale: `free_recorded` leaves out held chunks in read-write mode too, and `leaked` is forced to 0 under an unreadable kept slot (check.rs:195–201).
94. Spec §23 item 9 says "a `Normal` reservation refused"; the code raises pressure for any non-quiet reservation under the fresh-start condition, as K4 now says.
95. Due WIPE extents in a held chunk are zeroed and flushed again at every release, since the zero loop runs before the held skip (pool.rs:1296–1307).
96. The doc of `dirty_blocks_counts_what_the_next_commit_writes` mentions a failed pool the test never makes (tests/data.rs:673).
97. The soak's `stood` doc names only the wipe; a cut in a shortening's slot zeroing also stands (soak.rs:359).
98. dir.rs:19 and the spec's four "(amended: §23)" lines run past 100 columns.
