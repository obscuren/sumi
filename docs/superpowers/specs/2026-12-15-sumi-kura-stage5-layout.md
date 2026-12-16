# Kura Stage 5 B–M · Disk layout and ownership

## M recovery journal

Read-only compatibility bit 128 introduces type 35, keyed by operation
ID in the same low/high order as management results. Its low half is the
reviewed generation. A fresh request requires a live connection-bound
plan, the original caller and intent and a new check of the reviewed
tree. Periodic sync is allowed between review and execution. Reject
future generation numbers and ages of 512 commits or more. The 512
most recent results are retained, so an evicted operation cannot run
again. Commit is the tree generation, which may precede the successful
ring slot number if a write to an earlier slot was skipped. The value encodes
version (1 byte), phase (1), UID (4), scope digest (32), intent digest
(32), commit (8), undo GUID (16), undo number (8), UTC ns (8) and the
resolved, relative UTF-8 Kura destination, at most 914 bytes. Decode canonical
components, key, phase, bounds and undo pairing on load and on the
independent walk. A receipt is private and grants no data access.

Phase 1 is the manual pre-image publication. It includes every accepted
dirty write in that snapshot cut. Phases 2–4 mean copy, replacement
and merge respectively. A destructive operation advances the same row
in its second generation. A fresh copy has no prepared generation.
A prepared or merged result must name its undo. A copy cannot name one.
An exact restore of a missing path has no undo. Expired plans cannot execute. Restart never resumes an overwrite.
Receipt eviction leaves the independent manual snapshot intact.

No new staging tree is selectable. The normal commit walk owns all new
data and metadata, and the same two ring publications cover the pre-image
and the final live tree. The write projection runs both generations on
an isolated disk overlay before the writer starts. Prohibit shortening
the rewind history to satisfy a restoration. Exact extents are read
from the selected saved root, in pages of 16, with transfers of at most
64 KiB. Bound copied physical payload to 8 MiB per publication.

## K extensions

Read-only compatibility bit 64 covers these pool rows. All integers
are little endian. Unfamiliar layouts fail closed.

* Type 31, key (birth, address), stores a volume number (8), full
  block pointer (96) and one or more inclusive (first, last) u64 pairs.
  An open tail ends at u64::MAX. Retirement independently bounds it.
  The checker matches full pointer identity and exact reachability.
  A special tagged retention entry represents a rewritten node born in
  the same publication that put it in history. Ordinary entries still
  require birth strictly before retirement.
* Type 34, key (volume, snapshot number), stores current GUID (16),
  actor (4), UTC nanoseconds (8), operation ID (16), relative path digest
  (32), and rewrite count (4). Update on rewrite and remove with the
  last snapshot row. Only the latest rewrite is detailed.
* [Guard and manifest layout](2026-12-15-sumi-kura-purge-recovery.md)
  covers activation, slot replacement and final clearance.

## Earlier layout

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
| Pool | `(volume, 25, reserved ID)` | One private clone prefix, 40 bytes. See [shared live data](#shared-live-data). |
| Pool | `(volume, 50, 0)` | Removed volume, 128 bytes. Kind at 0, root at 8, cursor at 104. Padding zero. |
| Retention, tree 3 per snapshot | `(birth, 20, address)` | 120 bytes. Owner GUID at 0, exclusive retirement commit at 16, pointer at 24. Both key fields must match the pointer. |
| Volume, tree `256 + volume` | `(0, 5, address)` | 104 bytes. Reference count `u32` at 0, zero at 4..8, data pointer at 8. Count at least two. |
| Pool | `(chunk, 48, page)` | Bitmap pointer, unchanged. One bit per logical block, set while pending. |
| Pool | `(release commit, 49, sequence)` | 1–85 tuples of 12 bytes. Address `u64`, block count `u16` in 1–32, flags `u16` with only bit 0 (wipe) allowed. |

The volume name has a one-byte length `L` in 1–64 followed by its bytes.
Relative to `1 + L` the fields are UUID at 0, kind at 16, live root at 17,
creation commit at 113, next object at 121, limit at 129, reserve at 137,
newest active local number at 145 (zero if absent), flags at 153 (zero or a pending home),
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
For sets with remaining rows, the checker reconstructs the original
membership from saved rows and removal receipts and verifies that digest. A matching retry returns the saved identities without committing
again. A first publication reports its actual slot number separately from
the cut. A replay reports no new publication.

At most 4,096 hold records are admitted including released tokens.
A token binds one principal to one snapshot. Repeating the same transition
is harmless. Release leaves an inactive record so an old acquisition cannot
resurrect the hold. Active tokens must reconcile exactly with each header's
count. D also recognises released tokens for deleted snapshots. G must bound
the retry window before enabling management requests.

**Retirement audit.** Small changes leave the live tree through
`Vol::let_go`. Large tail removals use the range records below. Dirty
pages discarded before publication never acquire a saved identity.
`write_volumes` sends replaced nodes to the same decision as file data.
Both supply the volume ID and the tree generation. Before installing new
rows, the latest prior active cut in that volume receives each replaced
pointer born no later than its cut. Later births use ordinary pending.
The foreground insertion path reserves for distinct old paths, splits and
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

A writable mount with history or work features walks retained metadata and checks
ownership against readable allocation maps before dropping newer roots or
making pending space reusable. Missing bitmap pages use the reconstruction
path. An incomplete ownership proof stops this mount. This deliberately
adds mount work for pools with history. Measure that cost at L.

## Resumable work

D adds `WORK_RO` (bit 2, value 4). A range can exist on a pool without
snapshots. A removal also requires the set binding under `SNAPSHOT_RO`.
Writers verify all retained ownership before releasing any pending space.
A read failure or ambiguous allocation prevents a writable mount. As in
C, the trusted engine expects the caller to verify authority.

| Pool key | Value |
|---|---|
| `(op low, 23, op high)` | Removal receipt, 80 bytes. Principal at 0, volume ID at 8, local snapshot number at 16, snapshot GUID at 24, set GUID at 40, cut at 56, start generation at 64 and completion generation at 72. Zero completion means work remains. |
| `(volume, 24, slot)` | Detached range, 120 bytes. Object ID at 0, minimum remaining file offset at 8, frozen retirement generation at 16 and root pointer at 24. Slot is private to the current pool revision and ranges from 1 through 4,096. |

Each type has a pool-wide maximum of 4,096 records. Receipt operation
keys use the same split as set GUIDs. A pending receipt must match one
draining row by operation, volume, number, GUID, set and cut. Completed
receipts outlive the row. They supply the original member IDs for set
validation and retries. The engine returns the original ordered identities
on a matching creation retry, even after removal. Those IDs cannot open
a removed root. An identical removal retry returns the durable phase
without a new commit. Reusing the ID with a different target or principal
fails. Set, hold and removal evidence stays bounded until G implements
expiry. Exhaustion refuses admission before mutation.

### Ownership transitions

1. **Admission.** Hold tokens, open pins and protected kind block removal.
   A volume with a deletion or detached range cannot change membership.
   Close earlier dirty changes before reading the final list. Commit the
   receipt with the updated active head and a tombstone with no saved
   root. An empty list completes immediately. New lookups exclude the
   tombstone. Foreground retirements use only active cuts.
2. **Transfer.** Select the oldest durable job and consume at most eight
   entries from a single leftmost leaf. Prune empty ancestors and publish
   a replacement root for any remainder. The snapshot cursor is the last
   transferred key. For a block born no later than the previous active
   cut, change the owner and preserve the original retirement generation.
   Otherwise queue it pending at this transfer's tree generation. List
   metadata always follows ordinary pending. Never follow a deleted root.
3. **Publication.** Stage exactly one step before any retry of the tree
   writer. Write live, detached and retention trees with logging off,
   capture bitmap changes, then write global metadata and pending records.
   Flush before the slot and after the slot write. Only that publication
   selects the source change, destination, cursor, credits and receipt
   together. A skipped slot keeps the tree generation. A failed commit
   requires reopening. A successful final step removes the work root.
4. **Accounting.** `Pool::retention` checks the full pointer on its list
   in a committed generation. Count all stripes once. Use active cuts
   between birth inclusive and retirement exclusive to find the unique
   holder and charge manual or protected history. A draining manual cut
   reserves any charge otherwise lost until settlement. This applies to
   younger automatic lists without moving their entries. F adds the
   indexed sums, quotas and admission across writers.

### File ranges and pressure

Probe at most 33 tail entries for unlink, replacement or shrink. Up to
32 retire directly. For a larger range, split along two boundary paths
with the same volume tree ID and move whole interior subtrees by
reference. Keep the partial end page or BIG window on the live side
with its tail zeroed. Publish the detached tree with the new namespace
or EOF. On a committed range the minimum offset advances past the last
removed key. Remaining entries must be extents of the recorded object
born before the frozen retirement generation. New writes may use the
same offsets. No later cut can acquire the removed bytes.

A volume with a retained snapshot or tombstone cannot enter the dead
walk. For an otherwise removable volume, discard uncommitted splits
with the dirty tree. Its last durable root still owns those extents.
Drain previously committed ranges first, preserving the volume kind and
service wipe flag. Only then advance the old dead-volume cursor. The
existing service timer schedules work after recovery and while idle.

**L amendment for private ranges.** One range, one cursor and one
publication still delimit the step. On an attached volume without a
saved point or tombstone, and with no possible clone accounting
(service data or `CLONE_RO` clear), the worker may consume up to 192
entries across at most eight leftmost leaves. Every fully consumed
leaf and its empty ancestors are pruned. Only the final left path can
remain dirty, so the existing source height allowance covers all writes.
There are no destination inserts. Each physical retirement still uses
the durable range's original retirement generation and wipe requirement.
The eight-entry, one-leaf rule remains for all other work and the smaller
reservation retries retain their original bounds.

The engine reserves one step at a time. Let `H = 8` be maximum height,
`h` source height and `d` destination height. Allow three pool paths
of `2H + 1` blocks each for publication and `h` source nodes. A list
transfer inserts at most one key per selected entry. A detached range
can also retire up to `h` old volume nodes into the destination.
Reserve `2d` per possible insert plus two growth blocks when there is
a destination. The normal commit and dirty bitmap credits are separate.
The allocator accounts for both copies of each metadata block.

- A deletion records a one-entry allowance of `8 + 51 + 16 + 2 = 77`
  metadata credits, or 154 physical blocks. The sum of recorded job
  allowances cannot exceed pool capacity.
- A one-entry range step needs at most `8 + 51 + 16 × 9 + 2 = 205`
  metadata credits. The minimum 32 MiB pool has a freeing margin of
  230 metadata credits. Reopening reloads the same roots and cursor
  and needs no staging copy of the range.
- If the full batch does not fit, halve it through 4, 2 and 1. Only
  the final refusal raises ordinary pressure. `Event::WorkDeferred`
  records the volume and request size. The source remains owned and the
  service retries. K4 still controls when pending becomes reusable.
  Physical faults can prevent progress. The combined reserve review
  across ordinary writers and quotas remains part of F.

## Shared live data

The first shared extent sets `CLONE_RO` (bit 3, value 8). Earlier writers
must refuse the pool. At one owner the pointer in the file is sufficient.
At two or more, the volume's `(0, 5, address)` row counts all distinct
object IDs using that exact extent. That count includes private prefixes
and detached ranges until the batch which removes each reference. It
excludes other saved views. Each saved root carries its own immutable
table from the instant of the cut. The checker reads the table before the
object keys and verifies the counts independently in each view.

Cloning requires a live regular file and a fresh name on its volume.
A new file gets its own ID, owner, mode and generation. Inline values
are copied. Holes stay absent. Data pointers are shared only whole,
including BIG extents. A partial write or truncation replaces the
affected extent privately. An overwrite, unlink, replacement or detached
range drain must decrement first. Removing the second-to-last reference
deletes the row. Only the last release enters the ordinary retention
and pending decision. A removed volume drains detached ranges first.
While counts remain, remove up to four keys per commit from the high
end of the tree, keeping the count prefix reachable. After the last
count disappears the normal post-order walk resumes.

### Private publication

One mount-local lease per pool identifies the current copy. At start
close any dirty transaction. Capture the source identity and revision
and check the full stat and destination before every batch. A concurrent
writer can proceed. A changed source invalidates the copy before it
can share more data. Only the copied prefix needs independent durable
references. An uncopied suffix is never read through an old pointer.

Each step admits up to sixteen extents, halving the batch under
metadata pressure. The admission hook reports the intended logical
size, creation owner, physical metadata allowance for this batch and
whether this step publishes the name. The prefix uses a reserved
object ID without a directory entry or inode. Its pool key is
`(volume, 25, reserved ID)`. The 40-byte value has five `u64` fields.

| Offset | Meaning |
|---|---|
| 0 | Source object ID, less than the reserved ID |
| 8 | Source data generation |
| 16 | Logical size in bytes |
| 24 | Last copied extent's byte offset |
| 32 | Count of copied extents |

Publish each prefix, count changes and descriptor in the same commit.
The final commit replaces the descriptor with the new inode and directory
entry. A snapshot of this volume waits while private work is unsettled.
A lost mount, lease expiry, cancellation or conflict leaves an invisible
prefix. On the next available commit, detach it into the ordinary range
queue and retire references in bounded transactions. A missing descriptor,
an extent without a file or private owner, a forged count, or inconsistent
pointers disallow writable recovery.

### Space for release

In a detached range a single count update can change a path and one
sibling per level. Each replaced metadata block might need a new list
entry. Add `2H × (1 + 2H) = 272` metadata credits to D's one-entry bound
of 205. The first sharing transaction checks this additional headroom
before mutation. Every subsequent normal metadata reservation keeps
at least 477 credits free, including after remount. The allocator charges
both stripes. This is a conservative floor for the shared transfer.
See [combined pressure](#capacity-and-reversible-removal) for writer admission.

## Capacity and reversible removal

Bit 4 of `ro_compat` (`POLICY_RO`) is required before a volume can carry
a nonzero limit, reservation, warning or pending-home flag. A zero limit
is unlimited. Values are physical bytes. A warning or guarantee cannot
exceed a finite limit. `storage = own SIZE` accepts bytes, K, M, G or
KiB, MiB, GiB with a minimum of 8192 for the two root stripes. A restart
with an omitted size keeps any existing cap. Lowering a cap does not
discard bytes.

For each revision, count live metadata twice, data once and subtract
the extra live references of shared extents. Include detached ranges
and private staging. Sum retained bytes by inclusive birth and exclusive
retirement. Intersect each range with ordered active, chargeable and
draining cuts. A charge held during draining is part of quota, never an
extra physical allocation. The manual catalogue budget is 2048 bytes per
point. Two copies of a 405-byte descriptor and 61-byte binding at half
fill require 1864 bytes. Round up to half a page. The 4096-row bound
also applies to empty snapshots. Usage and owner indexes derive from
checked roots and can be discarded on restart. A cold ownership query
reads live inodes in pages of 96. Retained UID intervals are rebuilt
when the active root vector changes. Incremental live counts follow
creation, clone publication, replacement, chown, unlink and volume death.

For capped operations, fork allocator state, dirty trees, pending work
and the current generation. Project the real write path on an isolated
block overlay before accepting growth. The overlay discards repairs as
well as ordinary writes. Grouped writers see all earlier accepted calls.
A denied charge does not request pressure trimming. This trades memory
and CPU for exact admission. Cost scales with the dirty generation and
the volume scanned, which needs measurement under the final workload.

For maximum height H = 8 the base reservation is 2 × (2H + 2) = 36
metadata blocks. Take the larger of that and four split paths of
2h + 1 blocks for volume edits, allowing one level above the durable
root. Add dirty pages, pending extents, list paths and shared claims
separately. Keep 8H = 64 blocks for commit paths, plus bitmap pages
and an admitted background batch. Metadata consumes two stripes.
The existing 3% freeing margin and shared-work floor are independent
of a 2% system allowance rounded up. Only descendants of the supervisor's
accountd storage node can use that allowance on that service volume.
Protect other volumes' unspent guarantees in both placement calculations.

At most one home can have flags `(uid << 1) | 1`. Its descriptor retains
the original name, UUID, volume number and checked tree. It cannot have
history or outstanding range work. Hide the volume and reject stale node
access until the serialized account operation resolves. Pending state
survives failure of any service. When `new.ready` exists, a remaining
`NAME.new` supersedes `NAME`. Otherwise ignore the temporary files.
An active matching name and UID restores the original home. Only an
absent UID recorded as retired permits removal. Newly allocated users
can already be in the retired set. An unreadable or ambiguous record
keeps the home protected and prevents seeding. Apply this protocol
before boot-time home creation, after accountd recovery and after a
removal, including a failed preparation or lost reply.

## Management receipts and history connections

Pool key kind 26 uses the existing policy feature. The 16-byte request ID
contains a nonzero observed commit and a fresh random nonce. A 56-byte
value binds the 32-byte request digest (including principal and authority
class), 16-byte result identity and publication commit. Keep 512 recent
receipts and evict by publication. Require the current clean revision for
a new mutation, so eviction cannot turn a stale retry into a fresh edit.
Publish the result with the edit. The private control connection gives
privd one approval bound to the sender, process, application, request,
target incarnation and revision. Expiry is monotonic. Consume the grant
even if validation fails. A receipt grants no filesystem access.

History traversal starts from each authorised saved root. A saved child
connection acquires its own reader pin. Opaque page keys distinguish views
and revisions. Version pages also bind the live comparison, name and UID.
Data generation exhaustion fails before the first changing write.

## Retention and event records

Time metadata uses feature bit 32. Pool records use the following keys.

| Kind | Object and offset | Payload |
|---|---|---|
| 27 | 0 and 0 | Five u64 values for UTC high water, clock state, sequence, pressure commit and suppressed diagnostics |
| 28 | Volume and 0 | Last selected UTC hour, retained across point removal |
| 29 | Sequence modulo 10,000 and 0 | 64-byte event with sequence, time, actor, owner, reason, volume, object or cut number and target ID |
| 30 | Owner UID and sequence | Independent copy of the pending notice, at most 8,192 in total |

Automatic bucket bits 0 and 1 retain the first daily and weekly points.
The remaining bits store the UTC hour. Use the actual cut time for expiry
and clamp calendar dates at month ends. Clock states 1 and 2 suspend
time-based work. Bit 2 preserves a jump quarantine, including across a
subsequent invalid sample. Restart restarts the monotonic hour of evidence.
A pressure publication prevents further retirement until its transfer has
completed and no older rewind root blocks release. The service retries
writes only after the allocator itself reported shortage. Quota refusals
cannot trigger trimming.

The private control view serves `/var/state/kurafsd/events` relative
to its own root. Public `/var` never resolves to this stream. Fixed
256-byte lines allow offset reads with no private file copy per reader.
Reopen on a stale range after rotation. The panel receives only a summary
and ID through its broker. Acknowledgement requires the expected process,
the displayed ID and an authenticated owner connection. Console delivery
acknowledges after flushing its message. A lost acknowledgement permits
repeat delivery. Diagnostics about existing pool health and keep shortening
are observed at the next service tick, so a failed pool can lack its last
diagnostic. Automatic edits and their required notices publish together.

## Directory streams

`dir::watch::WATCH` uses a live directory channel. Register it before
enumeration. SCAN pages carry a sequence, object number and name. ACK
accepts only a completed, current scan. Restart a stale scan on BUSY.
WAIT blocks until a visibility change or invalidation. The server holds
at most one deferred request per connection. No durability is implied.
A replacement removes the prior object before describing the new name.
The channel fixes the volume. Reopen after disconnect or sequence wrap.

Allow eight watches per UID, 64 overall, 512 indexed names per watch,
32 queued events and at most 574 bytes per frame. Registration or rescan
over the name limit returns NO_SPACE. Overflow discards queued names
and stays readable until successful rescan and ACK. Permission loss and
detachment discard queued names and invalidate the stream. Persist no
registration or sequence on disk.

## Approved cleanup

The privileged connection holds an immutable, bounded selection under
the observed volume UUID and commit. Live plans have at most 256 entries
and 16 owners. Automatic plans name up to 256 GUIDs in one home and
exclude held or pinned points. The date is midnight UTC, exclusive.
Require a single unambiguous ASCII path at most 160 bytes long, and
refuse any prompt that cannot display the complete trusted summary.
The box names the owners by numeric UID. Recursive approval includes
sticky directories. Ordinary removal rules are unchanged.

Each path is independently approved. A private trial must admit all
unlinks or all tombstones plus receipts and notices, including the final
commit. Oversized selections or insufficient headroom fail intact.
Only publish the live change, owner records and operation result together.
Notices can append up to 160 UTF-8 bytes to the fixed 64-byte value.
Only the owner of the selected root gets the path. Other affected
owners receive a private notice without that enclosing path. The
diagnostic ring and public log never contain the raw path.

An automatic cleanup can retire multiple points of one volume in a
single generation. The removal principal stores class 2 in bits 32–63
and the actor in the low word. Require the same principal and generation
for all concurrent drains of that volume and require automatic type.
Only the oldest may carry a nonempty cursor. Transfer always selects
a surviving older point. Conflicting membership changes stay blocked
until all work drains. No reordering by local clock.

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
   positive reserved space. Allow one ordinary removal or one jointly approved automatic batch per volume. Walk each list
   tree and protect each remaining allocation. Ignore the deleted root.
   Never descend through a retired node into children already processed.
   Remaining keys must follow the cursor. An entry awaiting transfer can
   also be held by an older active cut. Once transferred, the destination
   list protects it. A final release goes through pending at the transfer
   generation. A completed deletion leaves no job.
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

Later milestones must specify additional records for accounting,
notices and purge traces before enabling their writers.
Those states have no encoding admitted by this revision.
