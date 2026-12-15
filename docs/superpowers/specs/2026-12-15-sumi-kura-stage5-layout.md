# Kura Stage 5 B–C · Disk layout and ownership

**15 December 2026** · [Design](2026-12-15-sumi-kura-stage5-design.md) ·
[Verification plan](../plans/2026-12-15-sumi-kura-stage5-plan.md)

This development revision (`0x0001_0005`) requires a fresh pool. Open refuses
a different version. The host leaves a recognised Kura partition in place.
There is no conversion path in this build. The number describes the disk
layout independently of the product release.

B introduced the volume header and two clear maintenance records. C uses
the same development revision and adds an optional feature bit. Ordinary
B pools can create their first set on C. The B writer refuses the new
bit on any retained copy. B's read-only fixtures set bit 0 of `ro_compat`
(`HISTORY_RO`). These may include clone and deletion records and remain
ineligible for writable open. A snapshot without a history bit fails
to load. Unknown pool records, kinds and states fail validation.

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
| 4..8 | Hold count `u32`. Must equal the number of active tokens in C. |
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

## Active sets and holds

The trusted engine takes an authorised principal, random set GUID, member
volume IDs, label, kind, time and bucket. It validates the whole request
and reserves space before changing a tree. It rejects duplicate members,
duplicate nonempty labels within a volume, service volumes, invalid IDs,
exhaustion and missing allocation evidence. Sealed volumes are eligible
for authorised system operations. The caller supplies a fresh entropy
source for member GUIDs. Guest volume creation now uses `sumi_rt::random_get`.
The host snapshot workload uses `OsRng`. Either source may fail the request.

The first active set selects `SNAPSHOT_RO` (bit 1 of `ro_compat`). Its
binding records live in the pool tree. The 16-byte request or token
GUID is split into two little-endian `u64` words for `obj` and `off`.

| Type | Key identity | Value layout |
|---|---|---|
| 21 (`TY_SET`) | Set GUID | 40 bytes. Principal at 0..8 and BLAKE3 request digest at 8..40. |
| 22 (`TY_HOLD`) | Token GUID | 25 bytes. Principal at 0..8, snapshot GUID at 8..24 and active byte at 24 (0 or 1). |

The digest input in order is ASCII `Kura set v1`, set GUID, principal,
three single bytes for kind, time validity and label length, UTC nanoseconds
(zero if absent), bucket, label bytes and sorted volume IDs. Each numeric
field other than the three single bytes is a little-endian `u64`.
The checker reconstructs each set from the saved rows and verifies that
digest. A matching retry returns the saved identities without committing
again. A first publication reports its actual slot number separately from
the cut. A replay reports no new publication.

At most 4,096 hold records are admitted including released tokens.
A token binds one principal to one snapshot. Repeating the same transition
is harmless. Release leaves an inactive record so an old acquisition cannot
resurrect the hold. Active tokens must reconcile exactly with each header's
count. In C these records persist for the lifetime of the catalogue.
Deletion and expiry require a rule for retiring replay evidence before the
management service can expose these operations.

**Retirement audit.** Data leaves the live tree through `Vol::let_go`,
including overwrite, truncate, unlink and replacement by rename. Dirty
pages discarded before publication never acquire a saved identity.
`write_volumes` sends replaced nodes to the same decision as file data.
Both supply the volume ID and the tree generation. Before installing new
rows, the latest prior active cut in that volume receives each replaced
pointer born no later than its cut. Later births use ordinary pending.
The insertion-only list reserves for distinct old paths, splits and
growth in addition to the volume change. The allocator charges both
metadata stripes. List nodes are written before bitmap capture.
Replaced list nodes, global trees and bitmap pages use ordinary ring
retirement. Only transaction-local logged global metadata may use
`free_now`. A volume with history cannot enter the removed-volume walk.
Service storage stays outside snapshot sets and keeps its wipe flag.

**Publication and reading.** Flush dirty volume trees, finish the previous
cuts' lists, install every final root and the operation evidence in the
pool tree, then use the existing data flush and slot protocol. A slot retry
can advance the publication number while keeping the tree generation.
Saved readers use a mount-local shared pin, GUID and immutable root.
They share the live read implementations but have no dirty-page overlay.
An old handle fails against a reopened pool, including a rewind.

A writable mount with active history walks retained metadata and checks
ownership against readable allocation maps before dropping newer roots or
making pending space reusable. Missing bitmap pages use the reconstruction
path. An incomplete ownership proof stops this mount. This deliberately
adds mount work for pools with history. Measure that cost at L.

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

Later milestones must specify additional records for staged work,
accounting, notices and purge traces before enabling their writers.
Those states have no encoding admitted by this revision.
