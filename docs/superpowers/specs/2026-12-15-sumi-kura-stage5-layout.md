# Kura Stage 5 B · Disk layout and ownership

**15 December 2026** · [Design](2026-12-15-sumi-kura-stage5-design.md) ·
[Verification plan](../plans/2026-12-15-sumi-kura-stage5-plan.md)

This development revision (`0x0001_0005`) requires a fresh pool. Open refuses
a different version. The host leaves a recognised Kura partition in place.
There is no conversion path in this build. The number describes the disk
layout independently of the product release.

The ordinary writer emits the new volume value and two clear maintenance
records. It cannot publish a snapshot, clone or deletion job. Fixtures
set bit 0 of `ro_compat` (`HISTORY_RO`) in the slot naming the catalogue.
A writable open, including rewind, rejects the bit on **any retained copy**
before loading trees or repairing pages. Read-only inspection supports
the records below. A snapshot without its slot bit fails to load. Unknown
pool records and unknown kinds and states fail validation. A later writer
must implement the corresponding retention rules before accepting this bit.

## Representation

All integers are unsigned little-endian. Ranges exclude their upper end.
`Key` is 17 bytes, in field order `(obj u64, ty u8, off u64)`, ordered by
numeric fields. `BlockPtr` is the existing 96-byte value including birth,
kind, level, block count and BLAKE3 checksum. Only 96 zero bytes mean null.
A tree node occupies one 4096-byte block. Data spans one block or 32 aligned
file pages (BIG). A metadata allocation occupies both stripes. The engine
checks the entire range against one chunk of the matching kind.

| Tree | Key | Value |
|---|---|---|
| Pool, tree 2 | `(volume, 16, 0)` | Volume, 306 + name length. The 8-byte ID counter at volume 0 stays separate. |
| Pool | `(volume, 18, local)` | Snapshot or deletion job, 384 bytes. At most 4,096 across the pool including jobs. |
| Pool | `(volume, 50, 0)` | Removed volume, 128 bytes. Kind at 0, root at 8, cursor at 104. Padding zero. |
| Retention, tree 3 per snapshot | `(birth, 20, address)` | 120 bytes. Owner GUID at 0, exclusive retirement commit at 16, pointer at 24. Both key fields must match the pointer. |
| Volume, tree `256 + volume` | `(0, 5, address)` | 104 bytes. Reference count `u32` at 0, zero at 4..8, data pointer at 8. Count at least two. |
| Pool | `(chunk, 48, page)` | Bitmap pointer, unchanged. One bit per logical block, set while pending. |
| Pool | `(release commit, 49, sequence)` | 1–85 tuples of 12 bytes. Address `u64`, block count `u16` in 1–32, flags `u16` with only bit 0 (wipe) allowed. |

The volume name has a one-byte length `L` in 1–64 followed by its bytes.
Relative to `1 + L` the fields are UUID at 0, kind at 16, live root at 17,
creation commit at 113, next object at 121, limit at 129, reserve at 137,
newest active local number at 145 (zero if absent), flags at 153 (zero),
128-byte key slot at 161, next local number at 289 and warning at 297.
The last two fields are new. Their initial values are one and zero.

| Snapshot range | Meaning |
|---|---|
| 0..4 | Kind (1 manual, 2 automatic, 3 protected), state (0 active, 1 draining), time valid (0 or 1), label length. |
| 4..8 | Hold count `u32`. Token ownership belongs to C. |
| 8..32 | Cut commit, UTC nanoseconds (zero if absent), schedule bucket (zero unless automatic). Automatic requires time. |
| 32..80 | Volume UUID, snapshot GUID, set GUID, 16 bytes each. |
| 80..176 | Saved volume root. Required for active rows with birth no later than the cut. Null during deletion. |
| 176..272 | Retention tree root. Null for an empty list. |
| 272..320 | Zero while active. Draining has operation GUID at 272, last completed retention key at 288 (zero before first batch), zero padding 305..312 and reserved blocks at 312. |
| 320..384 | Optional label, up to 64 ASCII letters, numbers, dots, underscores or hyphens. Excludes `.` and `..`. Unused tail zero. |

Use fresh nonzero 128-bit IDs from `sumi_rt::random_get` on Sumi or OS
randomness on the host. A writer must refuse missing entropy, collisions
and exhaustion. The cut and wall clock are insufficient for identity.
Catalogue validation binds each row to an eligible live volume and
requires unique snapshot GUIDs, one cut per set, strictly increasing cuts
per volume, correct newest active number and numbers below the next one.
Local zero is reserved. `u64::MAX` as the next number means exhausted.
Use checked arithmetic for IDs, counts, address ends and total reservations.
The decoder bounds the record count before insertion and checks lengths
before copying labels or allocating pending vectors.

## Roots and phases

1. **Ordinary commit.** Start from the chosen slot and earlier retained
   roots. Walk each chunk map, pool tree, bitmap pointers, live volumes
   and remaining removed-volume trees. A nonzero removal cursor must be an
   interior child boundary. A writer verifies its ancestor path before
   resuming. Previously released children may already have been reused.
2. **Active cut.** Include the saved root and its entire tree. A snapshot
   taken in a commit sees the final volume root. Publication is atomic at
   the slot. There is no separate partially visible creation state.
   Derive distinct holders per volume and extent from the trees first.
   Check the actual first cut, last cut and count against the sorted cuts
   in `[birth, retirement)`, or through the newest cut if still live.
   The newest saved holder owns the list entry for a retired extent.
3. **Deletion.** A draining row has zero holds, a nonempty list root and
   positive reserved space. At most one job per volume. Walk its list
   tree and protect each remaining allocation. Ignore the deleted root.
   Never descend through a retired node into children already processed.
   Remaining keys must follow the cursor. An entry awaiting transfer can
   also be held by an older active cut. Once transferred, the destination
   list protects it. A final release goes through pending at the new
   publication commit. A completed deletion leaves no job.
4. **Clone.** Read counts from the same volume view as the file references.
   Only distinct files can share exactly the same data pointer. Recompute
   counts anew for each saved view. An earlier ring reference may overlap
   pending only if the reference predates the release commit.
5. **Maintenance.** Two independent clear records sit outside the ring
   and allocator at pool blocks 75 and `pool_blocks - 76`. Each holds
   `KURAFS\0F` at 0..8, pool UUID at 8..24, its own block number at
   24..32, zeros through 4064 and the BLAKE3 digest of the first 4064
   bytes at 4064..4096. Both must match before any root selection,
   repair or write. A missing, torn, foreign, swapped or non-clear record
   stops every open. K will define maintenance recovery and quarantine.
   No ordinary open may infer a safe root from an unfinished purge.

Each reachable historical mapping must agree with the selected mapping,
including the second stripe. Each map rejects overlapping physical stripes.
This makes logical overlap sufficient to detect physical aliasing among
accepted extents. Identical metadata is revisited with each parent's own
bounds. A missing subtree, blind ring position or inconsistent ownership
prevents an explicit rebuild. At open, every chunk requiring reconstruction
is held fully allocated until proof is available. A held chunk cannot be
allocated, released, wiped or republished from an incomplete map.

Later milestones must specify additional records for hold tokens, staged
work, accounting, notices and purge traces before enabling their writers.
Those states have no encoding admitted by this revision.
