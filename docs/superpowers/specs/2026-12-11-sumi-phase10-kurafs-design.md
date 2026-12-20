# Phase 10: the Kura Filesystem, KuraFS (design)

Status: written for the owner's approval · 2026-12-12.

Written 2026-12-11, from a design talk with the owner the same day. It builds on `main` at a1dea2a
(phase 7.6 Tasks 1 and 2a merged; the rest of 7.6 is being built); the builder check read it against
fa9ad5f (7.6 Tasks 2b and 2c merged), which changes nothing here. Rebased on 2026-12-12 onto
`main` at 6b0b9ef (phase 7.6 closed); the references above (A1, A6, A8, `sumi_proto::homes`,
`write_passwd`, `write_hashes`) were checked again there. After the builder check the
designer settled the minor points it raised, marked **[builder check]** below. Nothing here was built or run,
and no `cargo xtask` was run. Where a claim about the code was checked against the source it says
"(read)".

**Names** [decided]: the **Kura Filesystem** (KuraFS; "Kura" for short in prose), as every
filesystem is named: the library crate `sumi-kurafs`, the service `kurafsd`, the tool `kura`
(the interface to the filesystem, owner), admin actions `kura.*`.

Markers: **[decided]** the owner's decision in the talk; **[proposal]** the designer's call, open
to correction; **[builder]** left to the plan or the implementer, with the bounds it must keep.
Every decision is listed in §14 with who made it.

Related documents: OS design `2026-12-06-os-design.md` §5.7 and §7 (phase 10); desktop design
`2026-12-06-desktop-design.md` §8.13 (Files) and §9.10 (program descriptions); security design
`2026-12-06-security-ipc-design.md` §2.2 (what even root cannot do); phase 7.6 design
`2026-12-11-sumi-phase7_6-fixes-design.md` §5.2 (the account record Kura stores); phase 7.7
design (the `/sys` layout); `docs/invariants.md` F1, F2, P11, M15, N10.

---

## 1. Why

From phase 7.6 on, code is written and compiled on Sumi, and it is lost at every reboot: `/tmp` and
`/home` live in `ramfsd`'s RAM, under QEMU's 512 MiB. The desktop (phases 8 and 9) wants real files
for settings, documents and app state from its first day, and the rules every app will build on
(permissions, frozen program versions, where programs are installed) are better settled before
there are apps. So the owner moved Kura ahead of the desktop (OS design §7, 2026-12-11). [decided]

The first promise of Sumi's filesystem is that **data is never silently corrupted** (OS design §1,
§2 anti-goals): detected damage is acceptable, silent damage is not. [decided]

## 2. Goals, non-goals, anti-goals

### Goals
1. What is written on Sumi survives a reboot and a power cut: after a cut the disk opens to a
   consistent recent state, never a mix. [decided]
2. Every block, data and metadata, is checksummed in its parent and verified on every read;
   metadata is kept twice so one bad block never takes a folder or the pool down. [decided]
3. Kura holds the whole system except the boot files: the sealed system volume `/sys`, `/usr`,
   `/applications`, the homes, the account record and system settings. `/tmp` stays in RAM.
   [decided: option B of the talk]
4. Snapshots: automatic, by hand, and before every system update; reachable from the shell
   (`.versions`) and from Files' Versions tab. [decided]
5. Permissions exactly as `ramfsd` enforces them today (F1), the execute bit included, with no
   root exception (N10, the no-root-gates rule). [decided in earlier phases; kept]
6. Program and library files are served as **frozen versions**, shared by every start of the same
   unchanged file (OS design §7, decided 2026-12-11).
7. A portable Rust library, `sumi-kurafs`, tested on the Mac at speed, with simulated power cuts at
   every write and fuzzing with damaged disks (OS design §5.7). [decided]
8. A format that can grow without reformatting: encryption (v2), mirrors, removing and adding
   disks. [decided: "leave room for v2 having encryption, whatever the option is"; the format
   improvements of §5.2 decided as a set]

### Non-goals (v1)
- **Encryption.** The format reserves room for every option (§5.2.8); nothing is encrypted in v1.
  v2's direction and open questions are recorded in §10.3. [decided]
- **Mirrors and self-repair of data from a second disk.** Room in the format; later phase. [decided]
- **Other filesystems** (FAT USB sticks, disks from Linux): with real hardware, later. [decided]
- **Deduplication.** Never as a table in memory (§5.2, improvement 9). [decided]
- **Compression.** The block pointer has a field for it; v1 writes everything uncompressed. [proposal]
- **The file picker and per-program sandboxes.** Moved to the desktop API talk (§11). [decided]
- **Partitioning tools.** A `disk` tool comes with real hardware. [decided]

### Anti-goals
- Silent corruption, ever. [decided]
- Kura "repairing" by quietly dropping data. On damage it reports, mounts what it can read-only and
  lets the person save files first (§8). [decided]
- A crash of the whole system because of what is on a disk. `kurafsd` is fuzzed and never panics on
  disk contents (§5.2, improvement 10). [decided]
- A root exception for files. Cleaning up other people's files is a named, granted action (§6.4).
  [decided]
- A format that must be reformatted to gain a feature the owner already wants (mirrors,
  encryption, removing a disk). [decided]

## 3. Constraints

- **Rust, MIT.** ZFS (CDDL) is the reference for the shape of the format, never a source of code.
  [decided] Borrowed crates must be MIT-compatible (OS design §3). BLAKE3's reference crate is
  CC0/Apache-2.0 (fine). [builder: confirm each crate's license when adding it]
- **The library is `no_std` + `alloc`** with the disk behind a trait, so the same code runs in
  `kurafsd`, in xtask on the Mac (writing the disk image) and in host tests. [proposal]
- **The block driver** (read): `/dev/blk0`, at most `BLK_MAX_CLIENTS` 8 clients, 16 requests in
  flight per client, 8 attached objects of at most 4 MiB each, at most 128 sectors (64 KiB) per
  request, and a `Flush` (done at once if the device has no write cache). Kura's commit order
  (§5.3) depends on `Flush`. Raising the per-request or per-object limits is allowed if measured
  to matter. [builder]
- **The disk today** (read): 4 MiB of test pattern, rewritten by xtask before every test boot
  (`xtask/src/main.rs` `disk_image`, `write_disk`); the ESP is a separate IDE disk that QEMU makes
  from a host folder (`fat:rw:`), which Sumi has no driver for.
- **Memory:** QEMU runs with 512 MiB. The kernel has no memory-pressure signal, and phase 10 adds
  none: `kurafsd`'s cache has a **fixed cap** from its configuration (`frames:N`, as `ramfsd`'s),
  sized beside `ramfsd`'s `/tmp` under the root job's frames; the frozen versions share its frames
  (§7.3). [builder check]
- **Today's file protocol** (read: `crates/sumi-proto/src/dir.rs`, `file.rs`): `OPEN`,
  `READ_DIR`, `MKDIR`, `UNLINK`, `RENAME`, `SET_MODE` on directories; `STAT`, `READ`, `WRITE`
  (32 KiB each), `SET_SIZE`, `SYNC`, `GET_SNAPSHOT`, `GET_SLICE`, `GET_VMO` on files. Kura
  serves the same protocol, so `std::fs`, musl and every tool keep working; additions are listed
  in §7.2.
- **Invariants kept:** F1 (owner/group/mode by the stamp, execute bit, no root exception), F2's
  intent (one user cannot starve the others, metadata counted, no abort on a full heap), M15 and
  P11 (only frozen objects are code; Kura holds the code authority as `ramfsd` does), N10 (services
  decide by capability; files are the one place uid and gid decide).
- **No `cargo xtask` while another session uses it**, during the plan and the build too (owner's
  standing rule); host `cargo test` is fine.

## 4. Approaches

### 4.1 The shape of the format [decided: A]

| | Approach | Trade-off |
|---|---|---|
| **A** | **ZFS-shaped**: checksum and birth commit in every block pointer; freeing by birth time and per-snapshot dead lists, no reference counts; each volume a set of objects; copy-on-write B-trees for metadata; a small clone table for instant copies | The design behind exactly the features wanted (volumes sharing a pool, snapshots, metadata twice, send, mirrors later); freeing rules simple enough to test hard under power cuts. Its known weak points are fixed in §5.2. |
| B | btrfs-shaped: one B-tree kind for everything, a reference count per block | Instant copies fall out naturally, but every snapshot and copy becomes reference-count updates across the tree, the source of btrfs's long history of "no space" and corruption bugs. Wrong risk for an integrity-first filesystem. |
| C | Start from RedoxFS (MIT, Rust, CoW) | Fastest first boot, but no checksums in parents, no volumes, no snapshots, no second metadata copy, not built for host crash testing; most of it would be rewritten and its format carried. |

Picked **A**, own code, ZFS as the reference, with the fifteen improvements of §5.2 (owner: "think
deeply here if there are pain points in ZFS's design that we can improve"; all fifteen accepted).
[decided]

### 4.2 Other choices made in the talk

| Question | Options | Picked |
|---|---|---|
| What lives on Kura | A: data only; **B: the system too** | B [decided] |
| Who changes `/sys` | **A: sealed, only an update service**; B: root, like Unix | A [decided] |
| Who installs programs | A: admins only; **B: admins in `/applications`, every user in `~/applications`** | B [decided] |
| On a bad checksum | A: detect only; **B: metadata twice, data once**; C: per-volume data copies | B, room for C [decided] |
| Encryption | **A: later, room in the format**; B: per-user; C: whole disk | A [decided] |
| Per-user space | **A: none by default, admin sets limit + warning**; B: fixed share | A [decided] |
| Commit interval | **A: group commits every 5 s, `fsync` durable**; B: every write durable | A [decided] |
| Disk layout | classic partitions; **one pool of volumes sharing space** | pool [decided] |
| A disk from another Sumi | **A: read-only, owners as numbers, `kura adopt`**; B: mounter owns all | A [decided] |
| Rescue login | a rescue password; **none, console only** | none [decided] |

## 5. The format

### 5.1 The disk and the pool [decided: pool of volumes; layout proposal]

```
blk0  ┬ p1  ESP (FAT): Limine, kernels, boot modules
      └ p2  Kura pool: everything else
```

The disk carries a **GPT**. Kura reads it and uses the partition with Kura's type GUID; a disk with
no GPT is not Kura's. In QEMU during development the ESP stays the separate host-folder disk and the
virtio disk carries a GPT with one partition, the pool, so a real disk with both partitions works
the same. [proposal; whether QEMU moves to one virtio disk with both partitions is §9.3]

Inside the pool are **volumes**, not partitions. They share the pool's free space; a volume may have
a **limit** (a maximum) and a **reserve** (a guaranteed minimum). Making or removing one needs no
repartitioning. [decided]

| Volume | Mounted at | Writes | Notes |
|---|---|---|---|
| `sys` | `/sys` (and the `/bin` view) | only the update service | sealed; versions kept (§9) [decided] |
| `usr` | `/usr` (`/usr/local`, `/usr/lib`, …) | root, through `sudo` | shared files added after install, as on Linux [decided] |
| `applications` | `/applications` | admins, through `sudo` (which is the admin box) | programs for everyone [decided]; root-owned `0755`, as `/usr` [builder check] |
| `etc` | `/etc` | root, through `sudo` (`accountd` writes the public `passwd` and `group`) | settings people may read and change, as on Unix [decided after the builder check] |
| `var` | `/var` | services | ordinary service state (`/var/state/NAME`, Kura's own event record among it), later logs (`/var/log`, with the log service) [proposal; paths in `docs/hierarchy.md`] |
| `home/NAME` | `/home/NAME` | that user (F1) | **one volume per user** [decided]; holds `~/applications` |
| `service/NAME` | nowhere | only service NAME | **a service's own storage** (§10.1): in no namespace [decided after the builder check] |

`/home` itself is a directory `kurafsd` serves listing the home volumes (root's, `0755`, as today).
[proposal]

### 5.2 The fifteen improvements over ZFS [decided as a set]

These were discussed one by one in the talk and accepted together. Items 1 to 7 are in the v1
format because they cannot be added later; 8 to 15 are behaviour.

1. **Block pointers name a logical place; a chunk map places it.** A pointer carries a logical
   address. The **chunk map** (a small B-tree, always cached) maps logical chunks of about 1 GiB
   to (device, offset) with a **profile**: `single`, `dup` (two copies on one device, far apart),
   later `mirror`. Moving data rewrites a chunk-map entry, never a parent, and checksums are
   unchanged because content is. This gives, later and online: adding a mirror, removing a disk,
   shrinking, compacting free space. **btrfs's trap** (all space handed to data chunks, none left
   for metadata, so "disk full" with free space) is avoided by two rules: one metadata chunk is
   always kept in reserve beyond the metadata in use, and a chunk that becomes empty is given back
   to the pool at once.
2. **Free-space records are a cache.** Which blocks are free is kept on disk for speed (per-chunk
   free-space trees or maps [builder]) but can always be recomputed by walking what is reachable;
   `kura check` does this and compares. Damage there costs time, never data.
3. **Freed blocks wait** (amended: §23) until both 64 commits **and** 5 minutes have passed before reuse, and the
   superblock ring keeps the last 64 commit roots plus one root about every 30 s back to 5 minutes
   (an `fsync` storm can make 64 commits in seconds). So the rescue shell can open any kept root of
   the last ~5 minutes (`kura rewind`). ZFS defers only two commits, which makes its rewind mostly
   useless. A pool that is nearly full may shorten the wait down to a floor of 4 commits, logged.
   `kura purge` is the one exception: it drops the kept roots that still reach what it erases, so
   rewind never goes back past a purge (logged). [numbers: proposal; time rule: builder check]
4. **Feature flags from day one:** `compat` (old code may read and write), `ro_compat` (old code
   may only read), `incompat` (old code must refuse). The superblock and each volume carry them.
5. **A 4 KiB minimum block and 4 KiB alignment, always**, whatever sector size the device reports.
6. **BLAKE3, 256 bits,** for every checksum. The algorithm id is in each pointer (room for others).
7. **Encryption room** (§5.2.8 below).
8. **One cache, not two** (§7.3).
9. **No deduplication table.** Instant copies use the clone table (§5.4).
10. **Damage is never a crash.** Every structure read from disk is checked before use; a bad one
    is an error up the call, not a panic. Fuzzed (§12).
11. **Big frees run in the background**, a bounded amount per commit: removing a large snapshot
    or volume never stalls writes.
12. **No `recordsize` tuning.** Kura picks each file's block size from how it is written
    (4 KiB to 128 KiB [builder]); files under a few hundred bytes live inside their object record.
13. **No access-time writes.** Only the modification and change times are kept.
14. **No clone tied to its origin.** Removing a snapshot that a clone came from is allowed; Kura
    moves the shared blocks' accounting itself (ZFS's `promote`, done automatically).
15. **`.versions` lists only real versions** (§6.2).

#### 5.2.8 Room for encryption [decided: v1 encrypts nothing; room for every option]
- Each **block pointer** has room for a 96-bit nonce, a 128-bit authentication tag and a key id;
  when encryption is on, the AEAD tag also serves as the checksum (OS design §5.7).
- Each **volume** has a key slot (a wrapped volume key). One volume per user means a key per user,
  so v2 can do per-user keys unlocked at login, a whole-pool key at boot, or both, without
  reformatting.
- **Names and metadata** are inside the encrypted part, unlike ZFS, which leaves names, sizes and
  snapshot names readable. Only what the pool needs before a key (chunk map, volume list, sizes for
  space accounting) stays outside.
- Room for **a key per file** (a key id per object), so a v2 `kura purge` can destroy a key instead
  of overwriting blocks; overwriting is not a guarantee on SSDs, which move data internally.

### 5.3 Commits and durability [decided: A, 5 s; details proposal]

- Writes collect in memory and go to disk in **one commit every 5 seconds**, or sooner when enough
  is dirty [builder: threshold]. A commit writes new blocks, then (after a `Flush`) the new root
  into the next slot of the superblock ring, then `Flush` again. A cut before the second `Flush`
  leaves the previous root; after it, the new one. Never a mix.
- **`fsync`** (`SYNC` on a file connection, `File::sync_all`) returns only when the file's data and
  metadata are in a finished commit. Concurrent `fsync`s share one early commit. v1 has no separate
  intent log: an `fsync` is an early commit. The superblock has a pointer slot for a log, so one
  can be added if `fsync`-heavy work (git) proves slow. [proposal]
- **Committed before they report success:** account changes (`accountd` `fsync`s its three files),
  `kura purge`, `kura clean`, volume changes, the update service's switch, `sync`, and a clean
  shutdown. So the system's own actions never vanish after saying "done". [decided]
- A power cut loses at most the last ~5 s of writes nobody asked to keep. [decided]
- **Superblocks:** a ring of slots at fixed places at the start and end of the pool partition
  (two copies of the ring), each slot checksummed by itself; at open, the newest valid slot wins.
  [proposal; exact count builder, at least 64 roots reachable as §5.2.3 asks]

### 5.4 Objects, trees, snapshots, clones [proposal; layout builder]

- Each volume is an **object set**: an object B-tree keyed by object number. A file or directory
  is an object: owner uid, gid, mode (with the sticky bit), size, times (modification, change,
  birth), link count, kind (file, directory, symlink), and its data pointers or, when small, its
  bytes inline. Room for extended attributes and ACLs (OS design §5.7). Symlinks and hard links are
  in the format from v1 so the POSIX layer (phase 13) and git do not need a format change; whether
  the protocol exposes them in v1 is §7.2.
- **Directories** are B-trees keyed by a hash of the name, holding the full name and the object
  number; a read of a directory returns entries in a stable order with resumable cookies, so a
  listing stays correct while it changes. The protocol's `ReadDir` cursor is `u32` today (read:
  `crates/sumi-proto/src/dir.rs`); it widens to `u64` (hash plus collision index) in `sumi-proto`,
  `sumi-rt`, `nsd` and the `std` overlay. [builder: exact key; widening: builder check]
- Every block pointer: logical address, size, **birth commit**, checksum (algorithm id + 256
  bits), level and type, copies wanted, compression id (0 in v1), and the encryption room of
  §5.2.8.
- **Snapshots** freeze a volume's root at a commit. Freeing follows ZFS: a block replaced or
  removed is freed now if born after the volume's newest snapshot, else it goes on that snapshot's
  **dead list** and is freed when no snapshot needs it. Each snapshot knows its unique bytes (what
  removing it frees), so `kura usage` can say it exactly.
- **Instant copies** (Files' same-disk copy, `cp --reflink`-like): a **clone table** counts
  blocks shared between live files; a block in it is freed when its count falls to zero. Only
  copies use it; snapshots never do. [decided: no dedup table; clone table is the design]
- **Clones of a volume** (used by the update service, §9) are writable copies of a snapshot.
  Removing the origin snapshot is allowed (§5.2.14).

## 6. What people do with it

### 6.1 Snapshots [decided]
- **Automatic** for every home volume: every hour, kept 24 hours; one a day kept 2 weeks; one a week
  kept 2 months. `sys`, `usr`, `applications` and `etc`: one **before every system update**, taken
  by the update service of every volume. **By hand:** `kura snap [VOLUME] [NAME]`.
- Space held only by **automatic** snapshots **does not count against a user's limit** (§6.3). When
  the pool runs low, Kura removes the oldest automatic snapshots first, logging each; snapshots taken
  by hand or before an update are never removed automatically. [decided: not counted; oldest
  automatic first]
- Space held by a user's **hand-made** snapshots of their own home (`kura snap`) **counts against
  their limit**: otherwise write, snapshot, delete, repeat would fill the pool past any limit, since
  Kura never removes those by itself. [decided after the builder check]

### 6.2 `.versions` [decided]
- Every directory has a hidden, read-only entry `.versions` (never listed by `READ_DIR`, reachable
  by name, as ZFS's `.zfs`). `ls ~/src/.versions/` lists the snapshots in which `~/src` existed, by
  time (`2026-12-11T14:00`, plus the name of a hand snapshot); `~/src/.versions/2026-12-11T14:00/`
  is that directory as it was. Opening a file there gives its bytes as they were.
- **Only real versions** (§5.2.15): for a file, `.versions` lists only snapshots in which its
  object differs from the next newer one (compared by the object's block pointer, so no data is
  read). Files' Versions tab uses the same list.
- **Permissions are the ones of the time:** walking into a snapshot checks each directory's and the
  file's mode, owner and group as they were then, with today's identity. A snapshot never lets
  anyone read what they could not read at the time. Everything below `.versions` is read-only.
- A deleted file is named in `.versions` of the folder that held it (`~/notes/.versions/<time>/
  secret.txt`), so it can be copied back. [proposal]

### 6.3 Space: limits, warnings, reserves [decided]
- **No per-user limit by default.** An admin sets one through the admin box: `kura quota bob 20G
  --warn 18G` is the home volume's limit and warning level. At the warning level bob sees a line at
  login (and later in Files' status bar); at the limit writes answer `NO_SPACE`. No grace periods.
- Usage is per volume, and a user's home is a volume, so a user's limit is simply their volume's.
  Files a user writes in another volume (`/tmp` is not Kura; `/usr` through `sudo` is root's)
  count against that volume. [decided: per user via volumes; consequence written here]
- A **system reserve** of a few percent [builder: number, at least 1 %] is usable only by writes
  on a connection that holds the reserve capability: the update service, `accountd`, logging. It
  is given **by capability, never by uid 0** (no-root-gates rule). [decided]
- **Freeing always has room:** a hidden margin (about 3 % of the pool, capped [builder: cap,
  e.g. 4 GiB]) usable only by operations that free space: delete, truncate, removing a snapshot,
  `kura purge`, `kura clean`. On a full pool anyone can still remove their own files. [decided]
- F2's in-memory rule carries over as **`kurafsd`'s memory** rule: per-client and per-uid bounds on
  what `kurafsd` holds in RAM for open files and dirty data, and a heap that cannot grow answers
  `NO_SPACE`, never aborts. [proposal: same `heap_room` probe as `ramfsd`]

### 6.4 Cleaning up others' files [decided]
F1 gives uid 0 no exception, so `sudo rm /home/bob/big.iso` is refused, as today. Instead:
- `kura usage`: totals per volume and how much snapshots hold, for anyone; per-user detail of
  other users only for admins (through the admin box).
- `kura clean PATH…` asks `privd` for the action `kura.clean` with the path as target; the box
  reads `remove /home/bob/big.iso (4.2 GB, owned by bob)`. On the grant, `kurafsd` removes exactly
  that path (recursively if it is a directory and the box said so) and nothing else.
  `kura clean --snapshots VOLUME [--before DATE]` removes automatic snapshots early the same way.
- Every clean is recorded in `kurafsd`'s event record (§21.10) and the owner of what was removed sees one line at their next
  login (`kura: an admin removed /home/bob/big.iso on 2026-12-11`).

### 6.5 `kura purge` [decided; details proposal]
- `kura purge PATH` removes PATH from every snapshot that holds it, whether the file is live or
  deleted long ago (named by the path it had). `kura purge --list DIR` shows what snapshots still
  hold under DIR. [decided]
- It **asks first**, naming what it removes and from how many snapshots (`remove ~/notes/
  secret.txt from 31 snapshots and the live folder? [y/N]`); `-f` skips the question. [decided]
- **Whose:** files the caller owned in each snapshot. Another user's needs the admin box
  (`kura.purge`, the box names the path).
- **Copies are separate files:** an instant copy (clone table) or a copy anyone made keeps its
  data; purge says so (`2 copies kept: ~/backup/secret.txt, …`). Purge never reaches another
  person's file by way of shared blocks.
- **Gone from the disk:** the blocks only that file used are overwritten before purge reports done
  (both copies, for metadata), and the kept roots that still reach them are dropped (§5.2.3), so
  "done" means erased, not "erased within 5 minutes". v2 with per-file keys destroys the key
  instead (§5.2.8). [builder check]
- **Snapshots change, with a trace:** purge rewrites each affected snapshot's tree (new roots by
  copy-on-write, the snapshot keeping its time and name) and records in the snapshot (when, by
  which uid, which path). `kura snap --info` shows the record. This is the one operation that
  changes a snapshot. Committed before it reports done (§5.3).

## 7. `kurafsd`, the service

### 7.1 One service [proposal]
`kurafsd` holds `/dev/blk0` (and later more disks) and serves every volume. It **replaces `ramfsd`
for `/home`**; `ramfsd` keeps `/tmp`. It publishes `/sys`, `/bin` (the same directory as
`/sys/bin`), `/usr`, `/applications`, `/etc`, `/var`, `/home`, `/disks`, and admin
nodes `admin:/admin/kurafs` (in `privd`'s view only, as `/admin/homes` is) and
`update:/admin/kurafs-update` (in the update service's view only; not below `/admin/kurafs`, since
`nsd` refuses a bind below a mount). `/home` is one `kurafsd` mount that serves every home volume
inside it; `/disks` is a directory of `nsd`'s, and each mounted pool is bound at `/disks/NAME`.
Stage 4 retired `sysfsd` (R95). Both `kurafsd` and `ramfsd` hold the
**code authority** (M15). Each needs to freeze executable snapshots,
including TCC output in `/tmp` (P11). Limit the configured holders to
these two services in `sumi-config`.

### 7.2 The protocol [proposal]
The same directory and file protocol as `ramfsd` (§3), so `std::fs`, musl, Fude and the tools work
unchanged. F1's rules apply word for word: owner/group/mode by the stamp the connection was opened
with, held directory connections act as their opener, `nobody` for unstamped, the sticky bit, the
execute bit for `GET_SNAPSHOT`, no root exception. Additions:
- **`RENAME` across directories of one volume** is atomic; across volumes it is `CROSS_DEVICE`
  (the tool copies, as on Unix).
- **`CLONE`** (an instant copy of a file to a new name, same volume) for Files and `cp`.
- **Symlinks and hard links** in the protocol: [builder: v1 if cheap, else the POSIX phase; the
  format has them either way].
- **Change owner** (`SET_OWNER`): only through `kurafsd`'s admin node on a grant (Files'
  Permissions tab and `kura adopt` use it); not by owners, as on Linux. [proposal]
- **Integrity of a file** (`INTEGRITY`): when its blocks were last verified (read or scrub) and
  whether any failed, for Files' Integrity tab and `kura status PATH`.
- **Versions of a file** (`VERSIONS`): the list `.versions` shows, for Files' Versions tab.
- **`GET_SLICE`** on a file of `sys` answers with a duplicate of that version's frozen
  object when the version budget allows. `std` starts the run-time linker
  through `GetSlice` only (B15). On other volumes it stays `UNSUPPORTED`.
  `GET_SNAPSHOT` serves them (R88, R89).
- **An open file is a connection that can be handed to another program**, as every connection can.
  This is all a future file picker needs (§11); Kura promises it and adds nothing for it.

### 7.3 One cache; frozen versions [decided: frozen versions in §7 of the OS design; cache proposal]
- `kurafsd`'s cache holds file pages as **memory objects**. `GET_SNAPSHOT` on an unchanged file
  returns a frozen object (M15) made once per version of the file and shared by every start of it:
  two starts of `/bin/fude` map the same frames; rewriting the file makes a new version and never
  touches a running program, so there is no "text file busy". A version's object lives while any
  handle to it does. This replaces 7.8's one-copy-per-start snapshots for files on Kura.
- A version is identified by the file's object and its data's root pointer, so "unchanged" is
  exact and cheap.
- The execute-bit rule is unchanged: a frozen version only for a connection opened for reading
  whose identity has `x` (F1).
- Frames of frozen versions are charged as today's snapshots are (F2's asker pays [builder: whether
  shared versions are charged once to `kurafsd` instead; the bound must hold either way]).

### 7.4 Restart [proposal]
`kurafsd` restarts like any supervised service. A restart is like a power cut for the writes it held:
it reopens the last commit; open connections end with an error; frozen versions already handed out
stay valid (they are objects the holders keep). Its supervisor's policy is `restart = always`.

## 8. Integrity, damage and rescue

### 8.1 On a bad checksum [decided: B]
- **Metadata:** read the second copy; if it matches, use it and rewrite the bad copy in place of
  the bad one (a repair on a single disk, which `dup` makes possible). Logged.
- **Data:** the read answers `IO`, the event is logged with the path, and the file's integrity
  record says which range failed and when. Other files are served as usual. If an older snapshot
  holds a different, good copy of the range, `kura status PATH` says so.
- **Both copies of metadata bad:** what lies below is unreachable; `kurafsd` reports the paths it
  can name and serves the rest.

### 8.2 Scrub [proposal]
Once a week, and when the machine is idle, Kura reads every block of the pool and checks it;
it also recomputes free space from the trees and compares (§5.2.2). Results go to `kura status`
and `kurafsd`'s event record (§21.10); a failure also prints one line at each admin's next login. `kura scrub` starts one by
hand.

### 8.3 Boot and the rescue system [decided]
The **boot module** (today's initial ramdisk) keeps a small rescue system: `init`, `nsd`, `devd`
and its drivers (`i8042`, `virtio-blk`, `rtc` for file times), the supervisor, `kurafsd`, `dispd`,
one `consoled`, a small rescue login piece that takes the console's session where `logind` would
(it starts Fude in the rescue view without asking for a password), Fude and the `kura` tool.
Everything else comes from `/sys`. [builder check: `rtc`, supervisor, rescue login]

- **The pool opens:** the normal boot; `init` starts the early set from the boot module, then the
  rest from a configuration on `/sys` (which is sealed). [proposal: two-stage configuration]
- **An earlier system version was chosen in the boot menu:** `kurafsd` mounts that version of `sys`
  (§9).
- **Damage Kura cannot repair, a missing pool, a blank disk:** the rescue console opens. `kurafsd`
  mounts what it can **read-only**. The console's top line says it is a rescue system and what
  Kura found (`RESCUE · Kura found damage on blk0 · disk mounted read-only`). Tools: `kura check`,
  `kura rewind` (§5.2.3), `kura copy-out` (to a second disk), `kura format`. A blank disk is
  offered `kura format`. Kura never "repairs" by dropping data on its own.
- **No password, and F1 does not apply.** One console, on the machine's own screen and keyboard (no
  network service runs in rescue, now or later), Fude as root in a rescue view (`/boot`, the pool as
  mounted, `/tmp`). `kurafsd` in rescue mode reads every file whatever its owner and mode, so
  `kura copy-out` can save anyone's files: whoever is at the machine at boot could read the disk
  from another system anyway. [decided after the builder check]
  Being at the machine when it starts is the trust line, as for turning off the protected areas
  (security design §2.2). Writes (`kura format`, mounting read-write, `rewind`) need a confirmation
  typed at that console. Encryption (v2) protects data from someone at the machine. [decided]
- **No `logind`, no `accountd`** in rescue. **No framebuffer** (`dispd` cannot start): the rescue
  shell runs on the serial port, where the kernel's log already goes. [decided; built in phase 10b:
  COM1 is output-only and kernel-owned today, so it needs kernel input support and a terminal
  service, and QEMU always has a framebuffer]

## 9. The system volume and updates [decided: sealed; mechanics proposal]

- `sys` is **read-only for everyone, root included**. Only the **update service** (`updated`
  [builder: name, per the naming rule: services get descriptive names]) changes it, through
  `kurafsd`'s update node, which no other view holds.
- **An update** is a bundle: a kernel, a boot module, and the contents of `/sys`. The update
  service (1) snapshots `sys`, `usr`, `applications` and `etc` (`before update <version>`),
  (2) writes the new `/sys` as a clone of the current version with the bundle's changes,
  (3) writes the kernel and boot module to the ESP beside the previous pair and adds a boot menu
  entry, (4) commits, (5) makes the new entry the default. The boot module carries its version id
  and `kurafsd` mounts the `sys` version with the same id, so a kernel and its system are never out
  of step. The ESP keeps the current and the previous pair; the pool keeps the matching `sys`
  versions (older ones removed by the update service). [proposal]
- **Going back:** the boot menu lists the previous version; choosing it boots the older kernel,
  boot module and `sys`. Automatic fallback when a new version does not come up (counting boot
  attempts) is **later**: it needs the boot module to change the menu's default on the ESP.
  [proposal; see the handover note]
- **In development:** `cargo xtask run` (x86 and interactive ARM) refreshes `/sys` on the run disk
  automatically, before QEMU starts, under the disk's lock, with `sumi-kurafs` on the Mac (owner
  ruling Q1, 2026-12-19; 6J-1). It writes only the sealed `sys` volume, in one commit (none if the pool is not dirty, which a current `/sys` leaves it; every commit also runs one drain step; all or nothing, so a full disk keeps the old committed `/sys`; new aliases are plain copies),
  and keeps every other volume, so the homes survive a rebuild. It never makes, formats or
  replays a disk: a missing `run/disk.img` stays missing (nothing attached), and a disk that is
  unsafe to write (no pool, damaged or unsupported, an active purge guard) is attached as found
  and not refreshed, with a message. The Git-ignored `run/disk.img` is outside `target/`, so
  `cargo clean` preserves it. Test boots start from a fresh image, which carries the shipped
  `/sys`. Each worktree keeps its own `run/disk.img`. Not yet run in a guest: no `cargo xtask run` or ARM boot of a refreshed disk has happened. Host tests only: `attach_tests` (1), `refresh_tests` (11, including the full disk, new alias, read-only-only, not-sealed and Degraded cases), `purge_tests` (1, a genuinely resumable purge) and two ARM tests (`disk_use`, `attach_existing`).
  The graphical default and `run --console` share that disk and its lock.
  Independent checkouts cannot overwrite one another's system by rebuilding.
  Only explicit ARM `build` output under `target/` may be replaced (`keep_disk`, which renames an
  old image to `.old`); `run` never replaces a disk, and an incompatible `run/disk.img` is
  attached as found for its owner to move away (Q10: pools are recreated by the owner, never by
  tools on their own). From the phase's close the format is versioned by its feature flags and
  old pools must keep opening. [builder check] The ESP stays xtask's. The update service's ESP step needs
  a FAT writer and the ESP on a disk Sumi drives: [builder: either QEMU moves to one virtio disk
  with GPT p1 (ESP) and p2 (pool), with an MIT FAT crate on both sides, or the ESP step lands
  with real hardware and v1's update service updates `sys` only when the kernel is unchanged].
- **The library search order** is `/sys/lib`, then `/usr/local/lib`, then `/usr/lib`, so a file in
  `/usr` cannot replace a system library a program was built against. `PATH` gains
  `/usr/local/bin` and `/usr/bin` after `/bin`. [Stage 4, R98]
- **A program started through `sudo` loads libraries only from `/sys/lib`** (A8 kept as it is): any
  admin can write `/usr`, so code a root program runs never comes from there. In `sumi-posix` this
  is the same mark A8 already uses (no `LD_*`, code only from the sealed system).
  [decided after the builder check]
- This gives the update service the right of security design §2.2 to write the boot files; no one
  else holds a connection to the ESP. [proposal]

## 10. Service storage and accounts

### 10.1 A service's own storage [decided after the builder check]

**The rule:** a service's own state belongs to that service. A service whose configuration says
`storage = own` gets a volume of its own, `service/NAME`, from `kurafsd` at start: a directory
connection handed to it as its configuration hands other grants, never bound in any namespace.
No process, root included, can name it, so none can read or change it; F1 still applies inside it
(the service is its owner). Only the rescue system reads it (F1 does not apply there, §8.3). Its
size counts against the system reserve's side of the pool, and its configuration may give it a
limit (`storage = own 16M`). [proposal: the line's spelling and the limit]

**Where it is "mounted"** (owner's question, 2026-12-12): only in the view of the one service it
belongs to (namespaces are per process, OS design §5.3). [proposal]
1. `kurafsd` publishes `storage:/admin/kurafs-storage`, kept only in `init`'s view: no session,
   `privd` or `sudo` program has it.
2. When `init` (or a supervisor under it) starts a service whose configuration says
   `storage = own`, it opens `service/NAME` through that node and hands the directory connection
   to the service as the start handle `storage`, as it hands grants today; `sumi-config` refuses
   `storage` where it is not configured.
3. The service binds it in its own view at **`/var/private/NAME`** (`accountd` reads
   `/var/private/accountd/passwd`, `…/group`, `…/hashes`). [decided 2026-12-12: the owner chose
   `/var/private` over `/own`, `/opt/private` and systemd's `/var/lib/private`; recorded in
   `docs/hierarchy.md`] In every other view `/var/private` is empty, so `sudo ls
   /var/private/accountd` finds nothing.
4. A service passes neither the connection nor a view holding `/var/private/NAME` to anything it
   starts (as A6 holds for `privd`).
5. In rescue, `kurafsd` mounts the whole pool read-only at `/pool`, each volume at its usual path
   below it (`/pool/sys`, `/pool/home/jeff`, `/pool/var/private/accountd`) (§8.3).
6. `kurafsd` starts from the boot module before `accountd` (§8.3's early set).

**Why** (the builder check's question 1 and the owner's "this feels bolted on"): putting the
password hashes in a root-only `/etc/shadow` would let `sudo cat` read them, against A1; a private
place for `accountd` alone would be a special case. Fuchsia shows the general form: each component
gets isolated storage through its capabilities, there is no global path to it, and no root. That
is Sumi's actor model applied to the disk, and the disk side of security design §2.2's "areas even
root cannot touch". Other systems compared (2026-12-11): Linux and BSD (`/etc/shadow`, root reads
it), macOS (`dslocal`, root reads it), Windows (SAM, readable by SYSTEM; Credential Guard isolates
secrets in a process even the kernel cannot read), Android (per-app storage; passwords checked in
secure hardware). [decided]

**Who uses it:** `accountd` now. The keyring (`keyringd`, security design §2.3) later, and through it
`sshd`'s host keys, Wi-Fi and browser passwords, tokens. Any other service whose state is internal
may use it; what people are meant to read or edit stays where Unix puts it (settings in `/etc`, logs
in `/var/log`, ordinary service state in `/var/state/NAME`). [decided; `/var/state` proposal]

**A stolen disk** is not something a running system can protect against: anything unencrypted can
be read on another computer, service storage included. Until v2 the slow Argon2 hashes are the
protection; v2's direction (§10.3) removes the hash file. [decided]

### 10.2 Accounts [decided in 7.6; placement decided after the builder check]
- The record is the three texts 7.6 defined, byte for byte (`passwd`, `group`, the hashes file, in
  `write_passwd`'s, `write_group`'s and `write_hashes`' formats), kept in **`accountd`'s own
  storage** (§10.1). `accountd` writes all three, then `fsync`s, before it answers a change (§5.3).
- **Where:** `/var/private/accountd/` in `accountd`'s own view (§10.1).
- **Public copies:** after each change `accountd` writes `/etc/passwd` and `/etc/group` (never the
  hashes) for programs that read them (POSIX's `getpwnam` later, brush's `users`, `ls -l`). They are
  copies: `accountd` never reads them back, so editing them changes nothing (`sudo kibi /etc/passwd`
  cannot get round `accountd`). [proposal: writes them root-owned `0644`; a stray edit is replaced at
  the next change]
- **Retired numbers stay retired:** 7.6 built `Accounts::retired` (read: `crates/sumi-accounts/src/
  lib.rs`): every uid **and gid** given by an add or freed by a remove is never given again in that
  boot. A fourth file in its storage, `retired`, holds that set (one number per line, ascending),
  written with the other three and loaded with them, so the rule holds across reboots. This
  closes 7.6's open gap (76-D13's cost) with the whole set rather than a high-water mark, because
  7.6's pick takes the smallest free number and a mark would not say which lower numbers are
  free. [designer, after reading 7.6 as built]
- `accountd` reads its storage at start and on restart, so run-time changes survive both. The
  image's `/boot/etc/passwd` is the **first boot's** record only: xtask writes it into `accountd`'s
  storage when it makes the pool. Programs that read `/boot/etc/passwd` today (brush's `users`,
  `ramfsd`) read `/etc` or `/svc/accounts` instead [builder: list them].
- **A1 is kept and amended** to say where the hashes live on disk: in `accountd`'s storage, which no
  process but `accountd` can reach in a normal boot.
- **Homes are volumes:** `useradd` makes `home/NAME` through `kurafsd`'s admin node (7.6's
  `MAKE_HOME` moves from `ramfsd` to `kurafsd`, same rules: `0700`, the skeleton, `EXISTS` if the uid
  owns anything); `userdel -r` removes the volume; plain `userdel` removes it only if it holds just
  the skeleton (7.6's rule) **and** none of its snapshots holds more than the skeleton; otherwise
  it refuses (`userdel: /home/bob's snapshots hold files; nothing removed (userdel -r removes them)`),
  keeping 7.6's "nothing a user wrote is deleted without asking". The snapshots go with the volume.
  [builder check]

### 10.3 Decisions for v2 (encryption), recorded now [owner: "mark decisions for v2"]

Decided now, for v2:
- **Per-user encryption, unlocked by the password at login**, the way ChromeOS (cryptohome),
  systemd-homed and iOS do it. Each home volume is encrypted with its own key; the key is wrapped by a
  key derived from the user's password (Argon2). Logging in means "this password unwraps this
  user's key". **For a user with an encrypted home there is no password hash on disk at all**: the
  hashes file keeps an entry only for users without one (system accounts, users who chose none).
  [decided: direction]
- **Optionally bound to a TPM**, so guessing from a stolen disk is impossible without the machine
  and rate-limited by the chip (as Android's Gatekeeper and Windows with a TPM do). QEMU can emulate
  a TPM for testing. [decided: direction; whether it is optional or required is open]
- **Names and metadata encrypted**, not only data (unlike ZFS). [decided, §5.2.8]
- **Keys per file**, so `kura purge` destroys a key instead of overwriting blocks (which an SSD does
  not guarantee). [decided, §5.2.8]
- **The v1 format already has the room:** a key slot per volume (so per home), a key id per object,
  nonce and tag per block pointer (§5.2.8). v2 needs no reformat. [decided]

Open for the v2 talk (each changes what v2 builds):
1. **Service storage and `/sys`, `/usr`, `/etc`:** encrypted under a machine key (from a TPM, or a
   passphrase at boot), or left in the clear? Without a key off the disk, encrypting them protects
   nothing.
2. **A forgotten password:** the home is lost, or a recovery key printed at setup (macOS's FileVault
   recovery key), or an admin's key that can also unwrap (which weakens "even root cannot")?
3. **Changing a password** re-wraps the key (cheap); an admin's `passwd bob` without bob's old
   password cannot, so it either needs the recovery key or means bob's files become unreadable.
4. **While a user is logged out** their home is locked: background work of theirs (scheduled jobs,
   a file-operations service, scrub) can only see encrypted blocks. Scrub can still check checksums
   (the tag is the checksum); what else must run while locked?
5. **Admins and encrypted homes:** `kura clean` and `kura usage` on a locked home see sizes and
   object counts but not names (names are encrypted); is that enough?
6. **Snapshots and `kura send`** of an encrypted home: sent still encrypted (a backup disk never
   sees plaintext), and received without the key?
7. **The rescue system** and encrypted homes: rescue can copy out only what it can unwrap; with a
   password, or never?

## 11. Moved out of this phase [decided]
- **How a desktop program asks for a file** (a per-program sandbox in `app.toml`, a file picker
  outside the program): to the desktop API talk. Kura's part is only that an open file is a
  connection that can be passed on (§7.2).
- **`/apps` is `/applications`** (and `~/applications`): the desktop design is corrected in the same
  change as this document.

## 12. Second disks and mounting [decided]
- **More than one disk** needs `devd` to drive a second virtio-blk device (today `pci:VVVV:DDDD`
  matches the first only, and `drivers.conf` publishes `blk:/dev/blk0`: read) and publish
  `/dev/blk1`, …. [builder check]
- **Its own pool:** `kura format blk1 --name archive` (admin box); its volumes appear under
  `/disks/archive`. Pools listed in `/etc/kura.conf` [proposal: name] mount at boot; others by an
  admin (`kura mount blk1`). Mounting is binding volumes into the namespace through `nsd`.
- **Backups:** `kura send VOLUME@SNAPSHOT --to /disks/archive` copies a snapshot (and later ones
  incrementally) to another pool, verified end to end by checksum. [proposal; may land after v1's
  core, §16]
- **A Kura disk from another Sumi:** mounted **read-only**, owners shown as numbers. An admin
  takes it over with `kura adopt /disks/old --to jeff` (admin box), which sets every object's
  owner and group to the user's and mounts it read-write. [decided: A]
- **A mirror** (`kura mirror add blk1`) and other filesystems: later. [decided]

## 13. The `kura` tool and the admin actions [proposal]

| Command | Who | Admin action (`privd`) |
|---|---|---|
| `kura status [PATH]` | anyone | |
| `kura usage` | anyone (others' detail: admins) | `kura.usage` for detail |
| `kura snap [VOLUME] [NAME]` | own home; others admins | `kura.snap` for others' volumes |
| `kura purge [-f] [--list] PATH` | own files | `kura.purge` for others' |
| `kura clean [--snapshots] PATH…` | admins | `kura.clean` |
| `kura quota NAME SIZE [--warn SIZE]` | admins | `kura.quota` |
| `kura volume list\|create\|limit\|reserve\|remove` | admins (list: anyone) | `kura.volume` |
| `kura scrub` | admins | `kura.scrub` |
| `kura format DEV --name NAME`, `kura mount DEV`, `kura adopt PATH --to NAME` | admins | `kura.format`, `kura.mount`, `kura.adopt` |
| `kura check`, `kura rewind`, `kura copy-out` | rescue console | (rescue; no `privd`) |
| `kura send` | volume owner / admins | `kura.send` for others' |
| `kura restore PATH` (Stage 5 M) | authorised historical reads and ordinary caller writes | no elevation |

**`kura restore PATH`** moved from v2 to Stage 5 M by owner decision on
15 December 2026. The [recovery design](2026-12-15-sumi-kura-stage5-m-restore-design.md)
and [acceptance plan](../plans/2026-12-15-sumi-kura-stage5-m-restore-plan.md)
were approved on 16 December. Browse accessible versions of files and
folders, including deleted paths, through `BROWSE` on the same saved
trees as `.versions` and `VERSIONS`. Preview, compare and
recover a copy by default. In-place replacement and folder merge require
a guaranteed pre-image of the current data. An ordinary write alone cannot
guarantee undo. Pool rewind remains a separate rescue operation.

Each admin action is a one-use grant on `kurafsd`'s admin node that passes exactly the request the box
named, as 7.6's `AccountGrant` does; policy lines in `user/conf/policy.conf` as
`accounts.add`'s (`group=admin password=yes remember=0`).

## 14. Decisions

| Decision | Who |
|---|---|
| Kura before the desktop | owner (OS design §7) |
| The name: Kura Filesystem (KuraFS), `sumi-kurafs`, `kurafsd`, `kura` | owner |
| Kura holds the system too (B) | owner |
| `/sys` sealed, changed only by the update service | owner |
| `/applications` (admins, box) and `~/applications` (users); not `/apps` | owner |
| `/usr`, `/usr/local`, `/usr/lib` for shared files added later, as on Unix | owner |
| Metadata twice, data once, room for per-volume data copies | owner |
| Snapshot schedule, `.versions`, snapshot space not counted against users | owner (agreed to the designer's three proposals) |
| `kura purge`, reaching deleted files too, asking first or `-f` | owner |
| Encryption later; format room for every option | owner |
| `kura restore PATH`, interactive file and folder recovery in Stage 5 M | owner, 15 December 2026 |
| Moving the file picker and sandbox to the desktop API talk | owner |
| No per-user limit by default; limit + warning by admin; system reserve by capability | owner |
| Freeing always has room; admins clean through `kura clean` and the box | owner |
| Rescue system in the boot module; no rescue password; console only; serial fallback | owner |
| Group commits every 5 s; `fsync` durable; system actions committed first | owner |
| Done-when of §15 | owner |
| Phase 10 closes after stage 6; update service, second disks, serial rescue in phase 10b after the desktop | owner (after the builder check) |
| Hand-made snapshots count against the user's limit | owner (after the builder check) |
| F1 does not apply in rescue | owner (after the builder check) |
| `sudo` programs load libraries only from `/sys/lib` (A8 kept) | owner (after the builder check) |
| Every service may have its own storage, in no namespace (Fuchsia's model); the account record lives in `accountd`'s; `/etc` holds settings and public copies | owner (after the builder check and a comparison with other systems) |
| v2 direction: per-user encryption unlocked by the password at login, no hash on disk for those users, optional TPM binding; open v2 questions listed in §10.3 | owner |
| One pool of volumes on a GPT partition; one volume per user | owner |
| Second disk as its own pool under `/disks`; foreign pools read-only + `kura adopt` | owner |
| ZFS-shaped format (A), own code | owner |
| The fifteen improvements of §5.2 | owner (as a set) |
| `var` volume; superblock ring layout; numbers (64 commits and 5 min, ~3 %, schedule ages) | designer |
| `kurafsd` replaces `ramfsd` for `/home`; both hold the code authority | designer |
| Library search order `/sys/lib`, `/usr/local/lib`, `/usr/lib` | designer |
| Update bundle with version-paired kernel, boot module and `sys`; manual fallback in v1 | designer |
| `retired` (uids and gids) in `accountd`'s storage | designer |
| No compression in v1 | designer |

## 15. Done when [decided]
In QEMU:
1. A C program compiled with TCC in a home is still there after a reboot, and runs.
2. QEMU killed in the middle of a large copy: the next boot shows the copy or no copy, never half
   of it, and every checksum matches.
3. A few bytes of the disk file overwritten from the Mac: Kura repairs metadata from its second
   copy, or names the damaged file and serves everything else.

And on the Mac: the power-cut tests and the fuzzing of §16 pass.

## 16. Testing [proposal]
- **Host, `sumi-kurafs`:** a simulated disk that can "lose power" between any two writes (and drop or
  reorder writes not yet flushed, as a real write cache may). After each cut: the pool opens to
  exactly the last finished commit or the one before, every reachable checksum matches, free space
  recomputed equals free space recorded, and every file that was `fsync`ed is intact. Random
  operation sequences (writes, renames, snapshots, clones, purges, volume changes) with a model to
  compare against. Fuzzing: damaged and random disks never panic, and report damage.
- **Host, `kurafsd`'s logic:** F1's tests carried over word for word (they run against Kura), the
  grants of §13, `.versions` permissions of the time, purge's "copies are kept".
- **Boots:** a two-boot test (write, power off, boot again on the same disk image, read), which
  xtask's test runner needs; the done-when checks of §15; the rescue boot (a damaged and a blank
  disk image).

## 17. Invariants to add [proposal]
New section "Kura (phase 10)", prefix **K**, written when built:
- **K1** (amended: §23) No block is overwritten in place while any kept commit root can reach it, except (a) the
  repair of §8.1, which writes into a bad copy exactly the bytes its parent's checksum names, and
  (b) purge's erasure, after it has dropped every kept root that reaches the block.
- **K2** Every block is verified against the checksum in its parent before any use; a mismatch is
  an error, never data.
- **K3** A commit is visible only after its blocks are flushed; the superblock slot is written
  after, and flushed before the commit is reported.
- **K4** (amended: §23) Freed blocks are not reused for 64 commits (floor 4 when nearly full, logged).
- **K5** `sys` is changed only through the update node.
- **K6** In a normal boot, F1 holds on Kura word for word; no root exception; a snapshot's
  permissions are those of its time. (Rescue is the one place F1 does not apply, §8.3.)
- **K7** (amended: §23) Freeing operations always have room.
- **K8** Nothing read from a disk makes `kurafsd` panic.
- **K9** A service's own storage (`service/NAME`) is handed only to that service and bound in no
  namespace; in a normal boot no other process can name it.
- Amended when `/sys` moves to Kura: F1 and P11 (name `kurafsd` beside `ramfsd`), F2 (a Kura twin
  of its memory rule), N11 (`/sys` and `/bin` are no longer `sysfsd`'s), B2, J13 and B15 (the image
  and who pays for it, `GetSlice`), A8 (where a program started as root takes code from), A1 (the
  hashes on disk, §10). [builder check]

## 18. Risks
- **The format is large** for one phase: chunk map, object sets, snapshots with dead lists, clone
  table, purge rewriting snapshots. Mitigation: the stages of §19; the host library proves each
  before `kurafsd` uses it.
- **Purge rewriting snapshots** is the one place a snapshot changes; it touches dead-list
  accounting. Mitigation: its own power-cut test sequences.
- **QEMU's emulated disk is slow**: 5 s commits help; `fsync`-heavy tools may be slow without an
  intent log (room kept, §5.3).
- **Memory:** the cache and dirty data under 512 MiB beside `ramfsd`'s `/tmp`. Bounded cache,
  measured in the boots.
- **The ESP question** (§9): updating kernels from Sumi needs the ESP on a disk Sumi can write.

## 19. Stages [decided after the builder check: phase 10 closes after stage 6]

Phase 10 closes after stage 6: the system on Kura, snapshots, purge, limits and clean, integrity and
scrub, rescue on the screen, and §15's done-when. Until then and after it, xtask writes `/sys` on the
Mac (QEMU stopped), which keeps `/sys` sealed: nothing on a running Sumi writes it. **Phase 10b**,
built after the desktop (phases 8 and 9), brings stage 7 (the update service with the ESP, second
disks and pools, `/disks`, adopt, send) and the serial rescue shell.

1. `sumi-kurafs` on the host: format, chunk map, objects, directories, commits, power-cut tests, fuzz.
2. xtask writes a pool into the disk image; two-boot tests in the runner.
3. `kurafsd` serving `/home` (volumes per user) with F1, replacing `ramfsd` there; service storage
   (§10.1); accounts in `accountd`'s storage with public copies in `/etc`; §21 items 3, 5, 7, 8
   and 11 (the driver's write flag, create with a mode, open files per session, the reserved
   parent job, the time zone).
4. Frozen versions and the cache; `/sys`, `/bin`, `/usr`, `/applications` from Kura; the boot
   module shrinks to the rescue system; two-stage configuration.
5. Snapshots, `.versions`, schedule, `kura` tool, interactive recovery, limits and reserves,
   clean, purge, watching a directory (§21.9); the event record (§21.10).
6. Integrity: repair from the second copy, scrub, `kura status`; the rescue boot.
7. (Phase 10b.) The update service; second pools, `/disks`, adopt, send; serial rescue.

## 20. Left to the builder
- Exact on-disk layouts (B-tree node format, object record, directory keys), block-size choice
  rule, superblock slot count, the commit threshold, the system reserve's and freeing margin's
  numbers within the bounds given.
- Whether the free-space cache is a tree or bitmaps per chunk.
- Crate choices (BLAKE3, a FAT crate if needed), each license checked.
- Whether symlinks and hard links reach the protocol in v1.
- Service and node names, by the naming rule (services get descriptive names).

## 21. From phase 7.6 and the follow-ups (read 2026-12-12)

Read after the rebase onto `main` at 6b0b9ef: the 7.6 spec's rulings (§13), 7.6 as built, and
`docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`. Each item says what it changes
here. [designer, unless marked]

1. **Retired numbers** (7.6 as built, 76-D13): uids and gids, stored whole; §10.2 above.
2. **Hashes zeroed, also on disk.** 7.6 zeroes old hash text in `accountd`'s memory (final fix
   wave, abd155b; `Record`'s `Zeroizing`). On a copy-on-write disk an old version of the hashes
   file stays in freed blocks. So: **a service volume is never snapshotted** (not by the schedule,
   not before an update, not by hand), and **its freed blocks are overwritten with zeros when they
   are released** (after the keep wait, §5.2.3), before any reuse. [proposal]
3. **The block driver's write flag** (follow-ups, "For Kura", 7.6 Task 7 m7): `virtio-blk` takes
   `block::WRITE` on any connection today. It declares its write flags and refuses `block::WRITE`
   on a connection opened without `dir::WRITE`; `kurafsd` opens `/dev/blk0` with `dir::WRITE` in a
   normal boot and **without it in rescue**, so the rescue system's read-only mount is enforced by
   the driver too, not only by `kurafsd`. Stage 3.
4. **Setting times** (7.6 built `file::SET_TIMES`, ordinal 0x18, with `SET_TIMES_NOW`): `kurafsd`
   serves it; the library has `set_mtime` (stage 1 plan, Task 6). No access time, as 7.6 says.
5. **A create that carries its mode** (follow-ups, 7.8 final review, still open after 7.6):
   `dir::Open` with `CREATE` gains a `mode`, which `kurafsd` gives the new object in the same
   commit item, so no file is ever `0644` for a moment; `sumi-posix`'s `open` sends one request and
   `SetMode` stays `chmod`'s. Touches `sumi-proto`, `nsd`'s forward, `sumi-posix` and the `std`
   overlay (one overlay task). Stage 3.
6. **Stat ids that survive a restart** (follow-ups, 78-B5). The service ID
   combines the pool UUID and volume ID. The file ID is the object ID.
   The pair survives service restarts and reboots for unchanged objects,
   including those on `sys` since Stage 4 (P8).
7. **Open files per session** (follow-ups, 7d final review M7): a session holds at most 64 files
   and directories open in `/tmp` and `/home` together (`CONNECTIONS_PER_APP`). Git and the
   desktop will want more. `kurafsd` keeps the per-app allowance rule but sizes it from a
   measurement in stage 3 (the builder picks the number; at least 256 per app if memory allows),
   and `ramfsd`'s stays as it is.
8. **A restart re-claims the reserve** (follow-ups, N1): a job's reserve goes back to the pool when
   it dies, so a restarting service must claim it again. Every file sits behind `kurafsd`, so its
   restart must not fail for memory: `kurafsd` runs under a persistent reserved parent job that
   keeps its reserve across restarts (the fix the follow-up names, as `logind`'s slots do). Stage 3.
9. **Watching a directory** (follow-ups, phase 6: "with the VFS (phase 10) or the desktop's Devices
   window, whichever comes first"): Files must see a folder change without polling. `kurafsd` gets
   a `WATCH` request on a directory connection, answered by events (created, removed, renamed,
   changed: name and object) on a channel it carries, bounded, with an "overflowed: read the
   directory again" event when the bound is hit. Stage 5. [proposal; the protocol's shape is the
   builder's]
10. **Logs** (follow-ups: "a log service (phase 9/10)", deferred): phase 10 builds no log service.
    `kurafsd` keeps its own **event record** in `/var/state/kurafsd/events` (repairs, scrub results,
    cleans, purges, shortened keeps; one line each, the newest 10 000), which `kura status` and the
    login lines read. `/var/log` is created empty and waits for the log service. [proposal]
11. **The time zone** (7.6 §5.3, 76-D16 and 76-C6: "changeable by an installer later"; the close
    lists it as not persisting until Kura): `logind` reads `timezone` from `/etc/console.conf` when
    the pool is there, else from `/boot/etc/console.conf` (rescue, a blank disk). xtask writes
    `/etc/console.conf` when it makes the pool; root changes it through `sudo`, and the change
    holds across reboots. Stage 3.
12. **Not changed by 7.6:** the account record's form (76-D13, the three texts byte for byte),
    `MAKE_HOME`/`REMOVE_HOME`'s rules (moved to `kurafsd`, §10.2), the 16-group limit (76-D14),
    brush patch 16 (`users` from `/svc/accounts`), A1, A6, A8.

## 22. Room for backups [decided 2026-12-12: "leave room in the design so we can integrate backups later"]

Backups are not designed in phase 10. This section lists what v1 must hold so that they can be added
later without a format change, and the questions a backup design will meet. References: ZFS
`send`/`receive` (incremental streams, bookmarks, resume tokens, raw encrypted sends), btrfs `send`,
macOS Time Machine (exclusions, holds while a backup runs).

**Already in the format:**
- A **birth commit in every block pointer** (§5.4): "everything that changed between two snapshots"
  is found by walking only blocks born after the first, without reading or comparing data. This is
  what makes incremental backups cheap.
- **Names apart from ids** (`TY_VOLUME_NAME` → volume id): a restore can receive into a new volume
  and swap names in one commit.
- **Checksums in every pointer**: a backup can be verified end to end, and a copy of a block can be
  checked against the original's checksum without the original.

**Added to the v1 format now** [proposal, made at the owner's request]:
1. **A uuid per volume** (16 bytes in the `TY_VOLUME` value), kept by every copy received from it,
   so a backup target knows "this is the same volume as last time" across renames and machines.
2. **A guid per snapshot** (in the snapshot item, stage 5), so an incremental stream can say "this
   continues from snapshot X" and the receiver can check it holds X.
3. **Bookmarks** (item type reserved now, `TY_BOOKMARK`): a snapshot's guid, commit and time without
   its tree, so an old snapshot can be removed and still serve as the starting point of the next
   incremental backup.
4. **Holds** (a `holds: u32` in the snapshot item, stage 5): a snapshot a backup is reading cannot be
   removed by the schedule or by pressure (§6.1) until the hold is released.
5. **"Do not back up" on files and folders** (a `flags: u32` in the inode item, bit `NO_BACKUP`;
   nothing sets it in v1): build output, caches and downloads can be left out, as Time Machine and
   the `CACHEDIR.TAG` convention do.
6. **Snapshots of several volumes in one commit** (the snapshot call of stage 5 takes a set of
   volumes): a backup of `/etc`, `/usr` and the homes is of one moment.

**Left to the backup design** (each recorded so it is not forgotten):
- **The stream:** `kura send` writes a versioned stream, independent of the on-disk format (its own
  feature flags, a checksum per record), so a target can be another pool, a file, or later a
  network service, not only a second Kura disk.
- **Raw sends:** with encryption (v2), a backup to an untrusted place (a home server, a cloud) carries
  the blocks still encrypted, nonce, tag and key id as stored; the target never holds the key (v2
  open question 6).
- **Resuming** an interrupted send: the stream is ordered by object and offset, so a resume point
  is `(object, offset)`.
- **Service storage** (`/var/private`, §10.1) is never snapshotted (§21.2), so it cannot be sent as
  a snapshot. A backup of it (the accounts, later the keyring) needs either a short-lived snapshot
  taken only for the send, removed and wiped after it, or an export by the service itself
  (encrypted). The choice is the backup design's.
- **Where backups run:** a backup service with its own storage (`/var/private/backupd`), its
  targets' credentials in the keyring, its schedule beside the snapshot schedule.

## 23. Changes through Stage 4

What building stage 1 (the engine library, `crates/sumi-kurafs`) changed or settled in this spec.
Each entry names its ruling; the rulings are in the stage 1 plan,
docs/superpowers/plans/2026-12-12-sumi-phase10-stage1-kurafs-library.md, "Rulings made during the
build". Where an entry and an earlier section differ, the entry holds.

1. **The timed slots (R6, R11).** §5.2.3's "one root about every 30 s back to 5 minutes" is built
   as: a timed slot at least 30 s after the newest timed root, written over the oldest timed
   position only while fewer than 10 timed roots exist or the second-oldest is at least 300 s older
   than the commit. So once the pool is 5 minutes old its oldest kept root always is too. The next
   timed position is the first after the newest counted timed slot's position that this session
   has not found refusing writes in both copies; 64 when there is none; none when all ten refuse
   (R6 as changed by stage 2, entry 14). No count is stored.
2. **The wait (R13).** A freed block waits at least 64 commits and at least 300 s of commit time,
   counted from the last root that reaches it: blocks freed in commit `N` are released at
   `(N − 1) + 64` at the earliest.
3. **An unreadable slot position holds release (R12, R14).** A ring position that reads `Io` in both
   rings counts as a kept root of commit 0. A recent one stops counting once a commit whose number
   falls on it is durable; a timed one once a commit has written it in both rings. Keep shortening
   and a read-write rewind zero such positions too; the rewind first zeroes every recent copy that
   would count again once the slots above `r` are gone, and writes `r`'s slot over the twin of
   every such timed copy (R40), and fails if one of those writes is refused (R12 and R14 as
   changed by stage 2, entry 14).
4. **The value layouts** (little-endian; key `(obj, ty, off)`):
   - `TY_SPACE` (pool tree, obj = chunk index, off = bitmap page): a 96-byte `BlockPtr` to one
     `KIND_BITMAP` block in a META chunk, page `off` of the chunk's bitmap (1 = allocated, pending
     blocks 1; zeros past its end).
   - `TY_PENDING` (pool tree, obj = the commit the extents were freed in, off = sequence from 0):
     extents of 12 bytes, `addr u64, blocks u16, flags u16`, at most 85 to an item; flags bit 0
     `PENDING_WIPE` (zero every copy before the extent becomes free, §21.2), other bits are damage.
   - `TY_CHUNK` (chunk tree, obj = chunk index, off 0, 32 bytes): `0` kind, `1` profile, `8..16`
     stripe 0, `16..24` stripe 1 (0 for SINGLE), `24..28` device of stripe 0, `28..32` device of
     stripe 1.
   - `TY_DEVICE` (chunk tree, obj = device id, off 0, 24 bytes): uuid `[u8; 16]`, blocks `u64`. v1
     has one device, id 1.
   - `TY_VOLUME` (pool tree, obj = volume id from 1, off 0, 290 + L bytes): `0` L (1..=64), the
     name, then from `o = 1 + L`: uuid (16), kind, root `BlockPtr`, created commit, next object id,
     then limit, reserve, newest snapshot, flags (8 bytes each) and a 128-byte key slot, all 0 in
     stage 1 and kept as read.
   - `TY_VOLUME` obj 0 (8 bytes): the id the next volume gets; ids are never reused.
   - `TY_VOLUME_NAME` (pool tree, obj 0, off = the name's cookie by the directory rule): volume id
     `u64`, then the name.
   - `TY_DEAD_VOLUME` (pool tree, obj = volume id, off 0, 128 bytes): `0` kind, `8..104` the tree's
     root `BlockPtr` as last committed, `104..121` the freeing walk's cursor `Key`.
   - `TY_DIR_ENTRY` (volume tree, obj = the directory, off = cookie, 10 + L bytes): object id `u64`,
     kind, L (1..=255), the name.
   - `TY_INODE` (volume tree, obj = object id, off 0, 85 bytes): kind (`u8`), nlink, uid, gid,
     mode (`u32` each, mode `0o7777`), size, mtime, ctime, btime (`u64` each, ns),
     key id `u32` (0), flags `u32` (bit 0 `NO_BACKUP`, §22), `data_gen` at bytes
     `57..65` (`u64`, R87), then 20 reserved bytes. There is no access time.
   - `TY_INLINE` (volume tree, obj = the file, off 0): the file's bytes, at most 1 024, only in a
     file with no extent.
   - `TY_EXTENT` (volume tree, obj = the file, off = the extent's first byte, a multiple of 4 KiB,
     or of 128 KiB for a BIG one): the data's 96-byte `BlockPtr` (1 block or 32).
5. **Rewind numbering.** After a read-write rewind to `r`, the next commit is `r + 1`, in session and
   after a reopen alike; the numbers of the dropped roots are used again. A backup design (§22)
   must not take a commit number alone as a root's identity: the number with its time, or a guid,
   names it.
6. **A forward clock jump.** *(Superseded by entry 15 in stage 2: the recorded time now follows
   the clock's steps while it is behind, and no longer stands still. Stage 1's text follows.)*
   The recorded time never goes back (`max(now, the newest root's time)`).
   After a clock that jumped forward is set right, the recorded time stands still until real time
   catches up: no timed slot is written, the oldest timed root stays, and release stalls (pressure,
   R18, still shortens the keep).
7. **R15.** A service volume's blocks written by a commit that never became durable (a power cut, a
   failed commit) are free after the next open and are not zeroed. Accepted until encryption (v2,
   §10.3); §21.2's wipe covers blocks that were released.
8. **R16.** A 128 KiB window is written as one BIG extent only when all 32 of its pages are dirty;
   otherwise its dirty pages go one block each.
9. **R18.** §17's K4 "floor 4 when nearly full": a `Normal` reservation refused for lack of room of
   a kind (metadata or data) while blocks of that kind are pending makes the next commit, once
   durable, shorten the keep to 4 roots (logged). The refused call is `NoSpace` with nothing
   changed; `kurafsd` commits and retries once.
10. **R19 (K7's scope).** §17's K7 holds for `unlink`, `rename` over a name, `set_size` to 0 or to
    an extent's edge, and `remove_volume`. Any other cut needs data blocks and may be `NoSpace` with
    nothing changed when data room is gone.
11. **R20, R21 (§5.2 item 2, §8.1).** Bitmap pages are a cache and never damage: one that does not
    read is rebuilt (read-write) or its chunk left out of the comparison (read-only). A block whose
    every copy failed with a disk error is `Unreadable`, not `Checksum`: a bad sector, not bad
    bytes.
12. **R22, R25 (the rebuild's limit, §17's K1).** A rebuild of free space treats the blocks below a
    node whose every copy is bad (`Checksum`, `Decode`, `Tree`) as free: a pointer that cannot be
    read cannot protect its block. Below a node or kept slot the disk could not read (`Unreadable`)
    nothing is freed: `rebuild_space` refuses, and open holds each chunk it would have rebuilt fully
    used until a later open can rebuild it. Open rebuilds only the chunks whose bitmap did not read.
13. **R26 (after the durable slot, §5.3).** Once a commit's slot is durable, the steps after it (a
    shortened keep, the release and its wipes) never make the commit or the pool fail, and an open
    never fails for them. A step that does not go through is logged and tried again at the next
    commit or open; a failed wipe keeps its extent pending, never freed unzeroed; a shortening that
    did not reach the disk releases nothing. A pool that failed before its slot was durable answers
    `Failed` to every call until it is reopened.
**Changed by the stage 2 build.** Entries 14 to 18 are stage 2's (the library's fixes of Part A, and the
Kura disk of the test boots); the stage 2 plan,
docs/superpowers/plans/2026-12-13-sumi-phase10-stage2-kura-disk.md, holds their rulings (R29 and
later, "Rulings this plan makes" and "Rulings made during the build"). Entries 1, 3, 5 and 6
above carry stage 2's changes too, each marked. Where an entry and an earlier one differ, the later holds.

14. **A ring sector that refuses writes (stage 2, R29, R30; the stage 2 plan,
    docs/superpowers/plans/2026-12-13-sumi-phase10-stage2-kura-disk.md).** A kept root is a valid
    slot that **counts**. Rule K: a slot at a recent position counts while its commit is within 64
    of the newest valid slot's (an older one sits at a position a later commit wrote, so that copy
    refused the write). Rule X: a slot at a timed position counts unless the other copy holds a
    newer slot at that position. A commit is durable once one copy of one of its slots (recent or
    timed) is written and flushed; each copy the disk refuses (`Io`) keeps its old slot and is
    reported as `Event::SlotRefused { block }`. When no copy lands, the same trees are written
    again under the same time and the next number; after 4 numbers the commit fails with
    `Disk(Io)` and the pool with it, so a number may be skipped. Only `Io` is a refusal. A timed
    position whose two copies both refuse is skipped by the timed cursor until the next open, and
    its old root still counts: nothing freed after it is released, and a shortening cannot zero it
    (`Event::ShortenFailed` at every commit) until the sectors take writes again (the
    double-refusal limit, R30). A shortening picks only slots that count, and writes the newest
    root's slot, not zeros, over a picked timed copy whose twin holds an older slot, so that
    stale root never counts again (R37). A stale copy whose twin is lost (torn by a power cut,
    or reading `Io` at open) counts again until the next timed write at its position; any read
    through it is `Damaged` (R38). A read-write rewind first zeroes every recent copy that would
    count again once the newer slots are gone, and keeps out every such timed copy by writing the
    rewind's own root's slot over its twin (R40), so one refusing timed sector does not stop
    rewinds. `open_at` of a root that does not count is `NoSuchRoot`.
15. **The recorded time follows the clock's steps (stage 2, R31; amends R11's "commit time").**
    A commit is recorded at `now` while `now` is not behind the newest root's time. While it is
    behind, the commit is recorded at the newest root's time plus the clock's step forward since
    this session's last commit (nothing when the clock went back, or when the session has no
    earlier reading, which is after an open). So a clock that jumps forward and runs on is
    followed from the jump, and one that jumps back keeps the timed slots (30 s apart) and the
    300 s release going; the record never goes back.
16. **Commits with only release work, and the bitmap writes a release leaves (stage 2, R32).**
    A commit whose volume phase leaves the pool tree and the chunk tree clean, with no bitmap
    rebuilt, writes only its slot, with no flush before it: the slot names the same roots as
    the last durable one, and the SYSTEM chunks that chunk tree names. Numbers advance, timed
    slots rotate and release moves on; the released lists' `TY_PENDING` deletions and the bitmap
    rewrites wait for the next commit that writes a tree, so an idle pool that commits writes
    two slot copies (four with a timed slot) and nothing else. Births are not checked against a
    slot's commit. After each release, at a commit and at open, `pages(cb)` metadata blocks per
    chunk whose bitmap the next commit rewrites are reserved quietly as `Freeing` (refused, the
    margin carries them, as before), and the check allows for them. Open reserves its rebuild's
    pages after its release, which may make the room.
17. **The dead walk retries a node that reads `Io` and releases only its own nodes (stage 2, R33;
    amends R27).** A removed volume's walk releases a node only when it reads as a node of that
    volume's tree. One that does not (no copy checks, or it is another tree's node and fails
    the tree-id check) is skipped with `Event::DeadSkipped`, never released, and what is below
    it leaks for the check to report. A node that reads the disk's `Io` stops the walk before
    it, the cursor not past it, and is tried again at each commit while the dead volumes after
    it wait; after 8 commits stopped before it at the same cursor in one open (counted in
    memory, so an open starts again) the next commit that meets it skips it as damage. Each node
    counts its own tries: in the commit that gives one up, another node reading `Io` still stops
    the walk. A step that stops with nothing visited and its cursor unmoved writes nothing, so
    its commit writes only its slot (entry 16). File data a dead leaf names is released unread,
    as a data block records no owner: a hostile dead tree that names another file's extent
    frees it, and the check counts that extent in `doubly_used` while both trees reach it. The
    image's author already owned those bytes, and nothing panics or stops (K8).
18. **The test boots' Kura disk is a disk of its own (stage 2, Parts B and C).** The 4 MiB `SUMI`
    disk that every other boot keeps is unchanged: those boots check its exact layout, so no Kura
    pool lives on it. The `kura` boot gets a separate 64 MiB Kura disk, written on the Mac by
    `cargo xtask kura-image [--fresh]` (`target/sumi/kura.img`; an existing Kura disk is kept, any
    other file is refused before it is touched) and checked by `cargo xtask kura-check [PATH]`
    (the check, read-only; exit 1 unless clean). The boot runs `kuratest` twice on one disk, with a
    cut between: boot 1 makes a volume, writes files, commits, makes one more change that it never
    commits, and is killed; boot 2 opens the same disk at that commit, reads everything back,
    checks, and commits again; the Mac then checks the disk and the files' bytes. When the shipped
    system moves to a Kura disk is `kurafsd`'s decision, in stage 3.

**Changed by the stage 3 build.** Entries 19 to 31 are stage 3's (`kurafsd`, service storage and
accounts on a Kura disk); the stage 3 plan,
docs/superpowers/plans/2026-12-13-sumi-phase10-stage3-kurafsd.md, holds their rulings (R49 to
R60 in "Rulings this plan makes", R61 and later in "Rulings made during the build"). Where an entry
and an earlier section differ, the entry holds.

19. **No system without a pool (Stage 4, R96–R97).** R96 retires R64's RAM
    pool. An absent device reported to `kurafsd`, blank disk, missing partition
    or unrecognised format leaves the published nodes bound. Operations below
    them return `IO`. `init` reports the error and skips the second stage.
    A damaged GPT or failure reading an existing pool still stops the service
    with exit 5 for supervised restart (R73). The log starts in front until a
    user switch, the desktop takes focus or console 1 attaches. A missing
    required device binding can also fail the supervisor's keep check first.
20. **Service storage reaches its service by Derive's `add` and `Server::adopt_node` (stage 3,
    R56; §10.1 point 3).** §10.1's "mounted" is an `add` of the derived view at
    `/var/private/NAME`, not a bind: a child cannot bind in its own view, and a bind through a
    scope would show the path to every view that keeps `/var`. `init` opens `STORAGE_NODE`
    (`/admin/kurafs-storage`, a node that only `init`'s view keeps; `sumi-config` refuses every
    other view, `/admin` and `/` included) and sends `OpenStorage { name }` with the server end
    of a new channel, waiting at most `STORAGE_WAIT_NS` (10 s). `kurafsd` makes `service/NAME`
    if it is missing and serves the end as a node connection through `Server::adopt_node`,
    whose opens' `on_behalf_of` is trusted as `home`'s is (the caller reads `Server::next_key`
    right before). `init` then gives the client end to `nsd` as an `add` and opens
    `/var/private/NAME` through the derived view as the start handle `storage`. A node with
    `storage = own` may keep no `/var` (the add would fall inside a kept path), and the key is
    refused unless the node is `init`'s direct child, a service, and an earlier node publishes
    `storage:` at `STORAGE_NODE`. K1's rule that `NODE` opens are only on `outgoing` stands.
21. **`accountd`'s record in storage, and the rules for saving it (stage 3, R57, R75, R76,
    R77; §10.2).** A change is written through `NAME.new` files and the empty marker
    `new.ready`: write `passwd.new`, `group.new`, `hashes.new` and `retired.new`; create
    `new.ready`; `sync_all` it (one commit holds all five); rename each `X.new` over `X`; remove
    the marker; write the `/etc` copies; answer. A timer commit can fall between any two
    requests, so without the marker a cut could leave a new `passwd` beside an old `group`. At
    start, a marker present means the new files win (each `X.new` where present, else `X`, and
    the renames finished); otherwise stray `X.new` files are removed. A save that fails before
    the marker exists is undone in memory and `accountd` serves on; at or after it, `accountd`
    answers `IO` and exits with code 5, so the restart recovers through the same load, and a
    save finishes a stale marker first. `accountd` also exits 5 when its configured storage is
    unreadable at start, rather than serve `/boot`'s record, which would drop every change since
    the first boot. When the storage is empty it loads `/boot`'s record and writes it to storage
    (`from /boot, written to storage`). When its storage answers `PEER_CLOSED` (a restarted
    `kurafsd`) it exits, and `restart = always` gives it a fresh storage; `init` does not track
    `kurafsd`'s restarts. The retired uids are kept in a fourth file, `retired`.
22. **The commit cadence (stage 3, R54; §5.3 "5 s").** `kurafsd` commits when the oldest
    uncommitted change is 5 s old (`COMMIT_INTERVAL_NS`, a timer armed at the first change after
    a commit), after 64 changing calls (`BATCH_OPS`, under the about 190 that `RESERVE_PER_OP`
    allows on 64 MiB), when `Pool::dirty_blocks()` reaches 2048 (`DIRTY_COMMIT_BLOCKS`, 8 MiB held
    in memory) and at a `SYNC`. Syncs pending together share one commit: `kurafsd` drains its
    port before committing and answers every sync drained with that commit's result; a sync with
    nothing changed since the last commit answers at once. A failed commit answers `IO` to the
    syncs and leaves the pool failed, so every later request answers `IO`.
23. **`OPENS_PER_APP` is 256, from a measurement (stage 3, §21 item 7).** `kurafsd` serves
    256 open connections per app (`Server::with_allowance`; every other service keeps 64). A host
    test counts the heap one open connection costs `kurafsd` and finds 265 bytes; `CONN_COST_MAX`
    is 2048, and a `const` assertion `OPENS_PER_APP * CONN_COST_MAX * 64 <= 32768 * 4096 / 4`
    keeps 64 apps at the full allowance within a quarter of the 32 768-frame cap that
    `kura.conf` and the shipped configuration give `kurafsd` (the number is written in three
    places: change them together). The `kura` boot holds 256 opens and sees the 257th refused.
24. **`keep_reserve` (stage 3, R51; §21 item 8).** A service line `keep_reserve = yes` (it needs a
    reserve in `limits`) makes its supervisor make, once per node, a held job below its own with
    the node's limits and `JOB_NEW_APP`; every instance's job is made below the held job with the
    same caps, no reserve and no new app. The reserve then stays claimed across restarts (J9
    gives a job's reserve back at its parent when the job ends, so a per-instance reserve must be
    found again at restart, under memory pressure). The held job lives as long as the `Children`
    does and is logged once (`NAME: reserve held across restarts`). The restarted instance is
    the same app to `nsd`. `kurafsd` and the test `crashy` use it.
25. **Stable stat ids (stage 3).** `file_id` is the object id; `service_id` is the pool uuid's
    first 8 bytes (little-endian) XOR (volume id << 32), with volume id 0 for `/home` itself, so
    ids are stable across restarts and distinct per volume.
26. **Code authority (R59, R88–R89).** Only `ramfsd` and `kurafsd` may
    receive the grant from `init`. Both require execute permission for a
    `GET_SNAPSHOT`. `kurafsd` freezes and shares versions as described below.
    `GET_VMO` remains unsupported there.
27. **`/admin/homes` keeps its path (stage 3, R58).** The homes node is published at
    `/admin/homes` with the homes protocol unchanged, so `privd`'s view and code stay as they
    are and only the server behind the path changes. `/admin/kurafs` waits for the `kura` tool.
    `MAKE_HOME`'s check that a uid owns nothing scans the `File` volumes only, and `/tmp` is not
    asked (R55): `accountd`'s retired set persists, so no new uid can own files in `/tmp`.
28. **One protocol change: `Open.mode`, `u64` cursors, `CROSS_DEVICE` (stage 3, R50; §5.4,
    §21 item 5).** `dir::Open` carries a `mode` after `flags`, read only with `CREATE` and kept
    as `mode & 0o777`, so a file made private is private from its first instant (std sends
    `0o644` unless `OpenOptionsExt::mode` is set; `sumi-posix` sends `mode & !umask` and no
    longer follows an exclusive create with `SetMode`). `ReadDir`'s cursor and `ReadDirReply`'s
    `next_cursor` are `u64` (0 still ends a listing). A rename across volumes, or one that
    names a name in `/home` itself, answers `CROSS_DEVICE` (-112; `std`'s `CrossesDevices`,
    `EXDEV`) with nothing changed.
29. **F1 is one function, and `/home` is a listing (stage 3, R52, R53; K6).** `kurafsd` decides
    with `sumi_ramfs::check_mode(uid, groups, owner, group, mode, want)`, which `ramfsd`'s
    `check` wraps; no copy of the rule exists. `/home` is a listing of the volumes named
    `home/NAME` (cookie = index + 1, `0/0/0o755` to `check_mode`); making or removing a name in
    it directly is `ACCESS_DENIED` for everyone, and only `MAKE_HOME` and `REMOVE_HOME` change
    it. One difference stays: on Kura `set_mode` updates the ctime and not the mtime, while
    `ramfsd` sets the mtime.
30. **Which settings moved (stage 3, R60; §10.2).** Only the timezone readers of
    `console.conf` (`logind`, `privd`, `tools::system::local_zone`) read `/etc/console.conf`
    first and `/boot/etc/console.conf` second (`sumi_config::console::read_conf`). `dispd` and
    `consoled` start before `kurafsd` and keep reading `/boot`. `/etc/passwd` and `/etc/group`
    are public copies of `accountd`'s record (`0644`, root), rewritten at every start and
    after each change; they are advisory and `accountd`'s storage is the authority. Sessions
    keep `/etc` and `/var` (`session_view::KEEP`), so `/var/private` is an empty directory in
    every session and `sudo` view.
31. **A test-only exit (stage 3, R62).** `kurafsd`'s argument `exit_after_commit N` makes it
    exit with code 0 right after its own N-th commit (line `stopping after commit {n} (test)`).
    It is armed only when no home was made at this start, and the marker file
    `var/state/kurafsd/test-exit` (made by `kurafsd` in the change set just before that commit)
    is absent, so a restarted instance never exits again. `kura.conf` uses
    `exit_after_commit 1`, since boot 2's first commit is its only sync.
32. **Raw disk isolation (R81 resolved by R83–R85).** Only `kurafsd` keeps
    `/dev/blk0` in a configured system that runs it. Other services receive
    named devices. The supervisor checks parent listings for up to five seconds
    before deriving each view. Bind scopes leave open authority unchanged.
    `raw_disk = yes` is reserved for configurations without `kurafsd`.
33. **File generations (R87).** A nonempty write or actual size change advances
    `data_gen`. Metadata changes leave it alone. Old inodes decode with zero.
    The frozen version key is `(volume, object, data_gen)`.
34. **Shared charges (R88).** `kurafsd` reserves separate quotas for system
    code (8,192 frames, 1,536 entries, no eviction) and other versions (2,048
    frames, 256 entries, least recently used first). A mapped reference
    survives eviction or restart. The frame bound allows two service lives.
35. **Serving code (R89).** Only `sys` offers `GET_SLICE` on readable files.
    The result duplicates a frozen version with reduced rights. Executable
    snapshots can fall back to a frozen copy charged to the caller. A slice
    has no caller quota and can fail if its budget is exhausted.
36. **Two-stage services (R93).** `init` serves `/boot` while waiting for
    `/sys/etc/services.conf`. It checks both configurations together, then
    supervises the second set separately. The graphical group remains gated
    by the display service and cannot start without the second stage.
37. **One boot module (R94–R95).** The early set includes drivers, namespace,
    supervision, display, console and `kurafsd`. `accountd`, `ramfsd`, `logind`
    and `privd` start from sealed `/sys/services`. The desktop image also
    carries the trusted shell, window and application services and Suzuri.
    The host syncs `sys` on the locked disk with QEMU stopped. It preserves
    other volumes. `/bin` names `/sys/bin`. Two independently materialised
    names in `sys` have distinct IDs even if the build supplied the same bytes.
38. **Installed programs (R98).** See [the hierarchy](../../hierarchy.md)
    for command and library search. A direct `sudo` request still resolves
    a bare name under `/bin` only. The marked loader keeps its independent
    system connection.
