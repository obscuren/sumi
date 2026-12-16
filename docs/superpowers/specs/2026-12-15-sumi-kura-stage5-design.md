# Kura Stage 5 — snapshots, space and recovery of earlier files

**Design approved · 15 December 2026 · integration baseline `08a33e98`**

This document defines the Stage 5 contract. The [milestone plan](../plans/2026-12-15-sumi-kura-stage5-plan.md)
defines how to test it. The [Kura design](2026-12-11-sumi-phase10-kurafs-design.md)
§§5–7, 13, 19, 21–23 and the [Stage 4 rulings](../plans/2026-12-14-sumi-phase10-stage4-system-on-kura.md#rulings-made-during-the-build)
are the starting point. The older documents call Kura Phase 10. Use stage
numbers here.

## 1. Design decisions

**Development policy agreed with the owner.** Until KuraFS v2 we may break the
disk format and start with a fresh pool. No upgrade path, dual readers, old
image fixtures or compatibility matrix in Stage 5. Give each incompatible
layout a distinct development revision, independent of the product version.
Use one writer and reader in the host and guest. An unrecognised layout is
a reason to stop before writing. Make a fresh image deliberately. This also
keeps a damaged current pool from silently passing a test as an empty one.

**What a person gets.** Save a named point in time, browse older files with
ordinary commands, copy one back, see why space is occupied and get a warning
before hitting a configured limit. An administrator can remove a specific
approved target. A program can follow changes to a folder. A power cut during
any of this must have a defined result, including on a nearly full disk.

| Question | Proposed answer | Consequence |
|---|---|---|
| Which history belongs to a name? | Follow the path in each saved tree. Show replacements as distinct objects. | A renamed file remains available under its old name. A deleted file is reachable through its saved parent. |
| What if a reader is using a snapshot? | Keep the reader valid, report busy on explicit removal and skip it under pressure. | Bound pins per client and identity. Report pinned space rather than invalidate a reader. |
| What happens to a home with history during account removal? | Refuse removal until history is explicitly dealt with. | No implicit destruction of manual history. Prepare the home operation before publishing account changes. |
| How aggressive is automatic cleanup? | Under real pool pressure reclaim the oldest eligible automatic point, then reassess. | Never spend history to resolve a user's quota refusal. |
| Who can purge and what does it erase? | Overwrite identifiable exclusive blocks. Require admin approval if the purge would discard pool-wide rewind history. | No guarantee about earlier untracked free space, independent copies or physical media. Review §9 before enabling this command. |

The schedule, default of no home quota, manual charge, automatic exemption,
capability reserve, service isolation and one-use administrator approvals
already follow the parent design. Validate the proposed numbers by measurement. Review the detailed
purge protocol before destructive work. Stage 6 owns integrity reporting, scrub,
repair and rescue boot. Stage 7 owns the updater, multiple pools and backup
transport. The owner added interactive `kura restore PATH` to Stage 5 M
on 15 December 2026. Its [separate design](2026-12-15-sumi-kura-stage5-m-restore-design.md)
was approved on 16 December. See the [operator guide](../../kura.md) for the delivered commands.

## 2. What must survive a crash

1. A selected root describes a whole transaction. Namespace, extent mappings,
   snapshot catalogue, charges, work cursors and durable events agree.
   A multi-volume snapshot has every member or none at creation.
2. An acknowledged `fsync`, snapshot or administrative change survives
   restart unless a later durable operation superseded it. Ordinary writes
   retain the Stage 4 group commit contract. A failed or lost reply can
   leave a committed operation. Query its ID before retrying.
3. No allocation or zeroing can touch a block still needed by any readable
   root, reader, private operation or recovery path. Uncertainty about a
   pointer is never evidence that its space is free.
4. Every persistent unit of unfinished work has an owner, a restart position
   and a budget to make progress. Repeating the last batch after a crash is
   safe. No deletion walks an unbounded tree in the service event loop.
5. The checker must independently explain every allocated block. A clean
   checker alone cannot prove a missing file should have survived. Compare
   names, bytes and access against a separate model of acknowledged operations.

Keep the existing data and metadata flush before publication and the slot
flush before success. Respect R26 after a durable slot. Separate **accepted**,
**committed** and **finished** for operations with background work. In
particular, purge has a later completion barrier. An unrecoverable write or
ambiguous flush stops new mutations in that session. Reopen from disk to establish
which state won. Never answer success on the basis of an in-memory root.

## 3. Persistent identity and publication

[Stage 5 B–C disk layout](2026-12-15-sumi-kura-stage5-layout.md) specifies
the initial revision and which records the reader can accept today.

The pool tree owns the catalogue. Large indexes live in separately rooted,
paged trees so `Pool::load` need not materialise every entry in memory.
All roots needed for a transition publish through the same pool commit.
Use the existing checked little-endian encoders and full `BlockPtr` values.

| Record | Key and contents |
|---|---|
| Volume | Existing ID and UUID, kind, live root, newest active cut, next local snapshot number, limit, warning, reservation, usage totals and index roots. |
| `TY_SNAPSHOT` | Volume ID and local number, volume UUID binding, snapshot GUID, set GUID, cut, saved root, UTC time and validity, kind, optional label, schedule bucket, holds (`u32`), state, dead-list root and purge trace head. |
| Retention | Per-volume lists ordered by cut, each indexed by birth and extent identity. Store full pointer, class, protected size, end of live interval and any exceptional holder information from §9. |
| Live sharing | Same-volume data extent identity and exact live multiplicity when greater than one. Freeze the evidence with the volume root so each old tree can be validated independently. |
| Work | Operation ID, volume UUID, kind, phase, immutable inputs, staged roots, cursor, reserved space and accounting deltas. Quarantine records also identify every copy to wipe. |
| Policy and audit | UID ownership index, schedule high-water marks, event sequence, bounded history and per-owner undelivered notices. |

Keep `TY_BOOKMARK` and `NO_BACKUP` reserved. Holds have durable owner tokens
so a retry cannot increment twice or release someone else's hold. No public
backup operations yet. Generate fresh 128-bit GUIDs with
`sumi_rt::random_get` in the guest and host randomness in image tools.
Use fresh volume UUIDs too. The current time-based home UUID helper can
repeat after a rewind. Refuse creation if uniqueness cannot be
established. Commit number and clock alone are insufficient. Validate lengths,
bounds, enum tags, owner, tree identity, checked arithmetic, non-overlap and
ordering on decode. Document concrete keys, byte offsets and maxima with
golden encoding tests before admitting the first persistent writer.

**Cut.** The single writer checks authority, the complete member set,
duplicates, names, capacity and reservations before changing anything.
Reject any `Service` member, including storage for accounts or application
grants. A sealed volume can be captured by authorised system work without
opening it for guest writes. Capture each final volume root after flushing
dirty volume trees in this transaction, before publishing the pool tree.
Replacements in this transaction belong to earlier cuts only. A second
request for the same volume gets its own transaction. Return GUIDs after
the durable slot. A set GUID records simultaneous creation. Individual
members can subsequently be removed unless protected as a set.

Use the transaction's tree generation `n` as the cut. In R29 a retry can
publish these trees in slot `k > n`. No intermediate slot exposed them.
Record the actual publication separately when reporting the commit. Order
by lineage and cut, never by wall time. A writable rewind discards the
later lineage including its indexes and invalidates outstanding tokens.
Check purge barriers before any rewind. Keep the existing recent and timed
slot rules for ordinary retirement.

**Lost replies.** Bind each mutating management request to an operation
ID, the caller and a digest of its canonical arguments. Persist its outcome
with the transition. A repeat with the same binding returns that outcome,
including any pending phase. A different binding is rejected. An expired
or unknown ID requires re-reading state and a new authorisation before retry.
Bound this journal independently of the diagnostic event ring.

## 4. Which block can be reused?

Treat a block as its **entire** pointer and volume lineage, including birth,
address range, kind, level, checksum and encoding. Count physical stripes
when measuring disk use. A metadata node may be shared across cuts of the
same tree. Different addresses with identical bytes give no sharing rights.

### Normal write path

1. Reserve the complete change before dirtying a tree. Keep volume identity
   through `data.rs`, `Vol::let_go` and `write_volumes`. Route both replaced
   volume metadata and data through one retention decision. Global pool,
   chunk and space metadata have their own ordinary retirement path.
2. While any live clone still uses an extent, adjust the live sharing table
   and keep the allocation live. An extent which never reached a published
   root may follow the existing transaction-local free rule.
3. At the last live reference, a normal extent born in `b` and retired in
   `r` belongs to exactly the retained cuts `s` with `b ≤ s < r` in that
   volume. Insert it once in the **newest** such cut's dead list. With
   no holder, send it to ordinary pending at `r`. A snapshot of an unchanged
   root needs no per-block increments. §9 handles exceptions after purge.
4. A pending extent remains allocated until the keep rules permit reuse.
   Preserve the 64-commit **and** 300-second normal wait, timed roots,
   pressure floor of four commits and restrictions for blind or refusing
   slots. A service extent still requires zeroing all copies and flushing
   before release. Never infer release from elapsed time alone.

### Deleting a snapshot

Serialize membership changes per volume. Reject held, pinned or protected
members. Commit a tombstone that removes the name from new lookups. Keep
the work root and its unprocessed entries reachable. New retirements use
the remaining active cuts. Freeze the predecessor relation during the walk.
Ordinary writes may continue if the cursor and charges remain consistent.

For each entry on the removed list, transfer to the closest surviving older
holder if one exists. Otherwise enqueue it in pending **at the transfer
commit**, never at its original retirement. Publish the cursor, destination,
source removal, allocation and charge changes together. Newer lists keep their entries. Recompute the unique-byte boundary of
the immediate successor and update any exceptional holder ranges.
Do not traverse already surrendered subtrees through a stale saved root.
Use the unprocessed list as ownership evidence once the tombstone is durable.
Only declare the job finished after the final batch. A blocked or unreadable
batch stays protected and reports a reason.

**Worked example.** One 4 KiB extent is born at 10. Manual cut 12 and
automatic cuts 15 and 18 see it. A clone is made at 17. At 19 the original
file is unlinked.
A live clone keeps the extent until 20. Then list 18 owns the entry.

| Operation | Entry location | User charge for this extent | Reusable now |
|---|---|---|---|
| Remove 15 | 18, also reachable from 12 | 4 KiB | No |
| Remove 12 | 18 alone, now unique to 18 | 0 | No |
| Remove 18 in batch 30 | Pending from 30 | 0 | No |
| Last relevant kept root expires and release succeeds | Free | 0 | Yes |

Reverse the first two deletions and remove the newest first in other tests.
An extent born at 16 must never transfer to 15. A data block shared by live
files counts once even if two users can read it.

### Independent reachability check

Extend both `check.rs` and space reconstruction. Walk every active root,
relevant ring root, work remainder, pending list, index and quarantine.
Validate overlaps in logical and mapped physical space. Reuse an already
verified subtree only for an identical pointer with valid tree, level and
key bounds. Detect cycles, repeated children within one tree, conflicting
births, partial overlaps, cross-volume aliases and forged or missing clone
counts. Count data references per view, even when caching validation.
A current pending block can legitimately appear in an older ring root.
A current active block cannot also be pending for release.

Reconstruct holder sets from actual roots and compare against the lists,
usage, owner index and bitmaps. Missing proof prevents allocation from the
affected region. If the region cannot be isolated, refuse writable open.
This tightens the old skip-on-damage rule for shared storage. Stage 6 can
repair or isolate damage later. Stage 5 must keep it from spreading.

## 5. Space, clones and ownership

### Counting without double charging

For a volume let `L` be the set of blocks reachable from its live tree,
`M` from manual and protected roots, and `A` from automatic roots. A size
below sums allocated bytes including duplicate stripes, with holes costing
zero and inline data counted in its metadata leaf. Charge volume data,
volume metadata and its sharing tree. Use disjoint categories.

| Reported value | Definition |
|---|---|
| Live | Size of `L` |
| Charged history | Size of `M − L` |
| Automatic only | Size of `A − (L ∪ M)` |
| Quota use | Live plus charged history plus attributable manual catalogue costs |
| Unique to snapshot S | Bytes reachable from S and no other active snapshot or live root. Removing S moves these toward release. |
| Pool overhead | Global trees, work, indexes and other administrative storage, counted separately from volume blocks |
| Pending and quarantined | Allocated bytes waiting for ordinary release or verified wipe, unavailable to writes |

Show logical file length separately. Unique values need not sum to history.
`usage` distinguishes reclaimable from immediately allocatable, includes
staged and detached trees once, and reconciles with total physical capacity.
The checker recomputes sets independently. Production uses byte sums by
birth range on dead lists. In a normal list a block is unique if born after
the previous retained cut. It is charged history if the most recent
chargeable cut at or before the list owner is at least its birth. Keep an
ordered index of chargeable cuts. Removing a manual cut may change the
charge of entries on **younger automatic lists**. Settle that range in
bounded batches and keep its charge reserved until settlement. Apply actual
holder sets for exceptions. Bind queries to a single revision, identify
pending jobs and restart a paged query if its revision changed.

Include a fixed per-manual-point metadata charge derived from the encoded
record and index budget, also shown in `usage`. Bound count, label length,
holds, work and index growth even on unlimited volumes. Pool overhead must
not provide an unlimited route around quota via repeated empty snapshots.
Publish measured bounds with the layout.

### Writes and pressure

- No home limit by default. Warn at or above the warning level at login.
  Refuse an increase beyond the limit with `NO_SPACE`. Permit a lower
  administrative limit than current use, with an explicit over-limit
  result. Always allow shrink, unlink and history release. If CoW metadata
  for deletion increases charge, report it and block growth until resolved.
- Preflight the resulting live and retained sets **together**. Replacing
  data seen by a manual snapshot can increase charge by the entire new
  allocation. Track outstanding reservations across grouped clients.
  Reserve conservative physical costs including both metadata copies,
  splits, pending pages and restart work. Reconcile against actual use at
  commit. A quota refusal must leave no partial mutation. If a conservative
  estimate alone denies a fitting write, measure an isolated staged change
  before returning a definitive quota error.
- Keep the existing `margin_for` exclusively for freeing and its required
  commit machinery. Propose a separate 2% system reserve of the data region,
  rounded up. Only a specifically delegated storage connection may spend
  it for account state, authorised logging and eventually updates. Never
  grant it through UID, membership, raw file opens or an ordinary admin box.
  A volume reservation protects its unspent guaranteed capacity from other
  writers. Reject impossible guarantees and reservations above a limit.
  Check metadata and data placement as well as total bytes.
- `storage = own SIZE` adds a persistent service volume cap. Omitted size
  keeps current behaviour. Validate configuration, boot provisioning,
  existing usage, restarts and reductions without truncating service data.
  System reserve access does not override the cap. Disk reserve, the
  supervisor's memory reserve and frozen executable budgets are independent.
- For oversized unlinks or truncations, detach the old extent range in the
  namespace transaction, protect it with a durable cursor and retire it
  incrementally. Freeze the correct original retirement boundary. A cut
  taken after unlink cannot acquire the removed bytes. Serialize conflicting
  membership changes until old-owner accounting completes. The new EOF
  takes effect immediately, including zeroes after regrowth. Bound each step
  by writes, metadata and time. Prove a worst-case step plus restart fits
  the margin on the smallest supported pool. If necessary reserve work
  credits when admitting growth. Physical damage can prevent progress.
- On actual pool shortage, drain available releases and unfinished frees,
  then evaluate the oldest eligible automatic point across homes. Skip
  pinned, held, manual and protected points. Stop for reassessment after
  each deletion, including any delayed release. Do not cascade through
  history while waiting on blocked slots. Use existing logged keep
  shortening only under its pressure rules. If nothing can help return
  `NO_SPACE` with a reason. No silent loss of protected points.

### Copy and identity rules

`CLONE` takes a readable live regular file and a writable destination
directory on the same volume. Create an independent object with normal
creation permissions at a fresh name. Check both handles and the requester's
authority. Reject service storage, historical destinations, cross-volume
requests and guest changes to sealed data. Copy inline values directly.
Share full data extents only. Preserve holes and private CoW on partial
writes, truncation and replacement. Never attach a new live reference to
a retired extent. Historical restores use an ordinary byte copy. Large
clones stage privately with a pinned source revision and publish the name
atomically after revalidation. Abort safely on conflict.

Host `sync_sys` can use this mechanism for identical `SameAs` entries
within the sealed image while preserving separate IDs and modes. Keep the
independent copy path where it is unsuitable. Leave hard-link and symlink
protocol exposure for the POSIX phase. A general `READ` cache needs
measured benefit and a separate hard memory ceiling.

Index UID ownership of live File objects and retained history. Track
intervals of nonzero ownership per UID and volume across cuts, including
changes due to purge. Verify against a full walk in tests. Preserve
`accountd`'s retired UID and GID rule, including the private `again` path.
A name reused for a different account gets a fresh UUID. Never expose a
previous holder's history.

**Home removal.** `privd::remove_user` currently removes the volume before
the account and may recreate only the skeleton on failure. Prepare a
durable, reversible detach instead. Check sessions, identity, skeleton or
recursive permission, history, pins and work. Block new opens and automatic
snapshots for that pending removal. Bind it to the account incarnation.
On a definite refusal reattach the same tree. On success drain it like a
removed volume. On reply loss reconcile against authoritative account
state before home seeding or reusing the name. If that state is unavailable
keep the volume protected. Prevent a second removal or recreation racing
the decision. Explicit history removal is required even with recursive
home removal. Keep generic volume commands out of this protocol.

## 6. Browsing history

Milestone G supplies the history primitives below. Milestone M builds
[interactive file and folder recovery](2026-12-15-sumi-kura-stage5-m-restore-design.md)
on that foundation. Its query must retain selectable saves equal to live,
resolve missing ancestors and find changes deep inside saved folders. A
destructive recovery needs a durable pre-image even if no scheduled point
contains the latest edit. The [M plan](../plans/2026-12-15-sumi-kura-stage5-m-restore-plan.md)
defines the review and acceptance gates.

`.versions` is a reserved virtual directory in live, snapshot-capable
directories. Hide it in ordinary listings. Reject real creates and rename
targets with this component. There is no recursive history inside a saved
tree and none in synthetic `/home` or private service storage.

- `~/src/.versions/` lists accessible cuts in which that path was a
  directory. Use a UTC timestamp, optional safe label and stable numeric
  suffix for collisions. Provide an ID-based name for unknown time.
  Walk the saved tree from the volume root. A deleted child can be copied
  out from its nearest surviving ancestor's history.
- `VERSIONS` takes a parent and name so deleted files work. Return paged
  records with snapshot ID, display name, size, times and opaque version
  identity. Walk newest to oldest, comparing with the next newer visible
  state, initially live. Collapse adjacent equal versions. A missing path
  breaks a run. Skip inaccessible states without reporting their existence
  or revealing comparisons to them. Use volume UUID, object ID, `data_gen`
  and visible inode metadata. A neighbouring B-tree edit alone changes
  nothing. No payload reads. Prevent generation wrap from aliasing an old
  version. Distinct writes of identical bytes are distinct generations.
- Require the live authority to reach the entry point and the opener's
  stamp under the historical owner, group and mode at **every** saved
  component. Reapply normal search, enumeration and read checks. No UID 0
  exemption. An opened handle retains the opener's bounded rights under
  F1. Do not leak protected names in counts, error details or cursors.
- Carry an explicit historical view in every node and child connection.
  Pin its GUID until the last close or peer death. Connection death on
  service restart requires reopening. Scope cookies to view and revision.
  Reject mutation through either end of rename, clone destination,
  attributes, truncation or a forwarded handle. Keep executable
  `GET_SNAPSHOT` and `GET_SLICE` separate from disk history. Propose
  refusing both on historical connections. Copy a file back to run it.

## 7. Time, notices and directory watches

**Automatic roots.** One point covers all applicable retention tiers for a
home. Schedule each provisioned home independently, including while its
owner is logged out. Skip homes pending removal. Use UTC hour, day and ISO week buckets. Keep hourly points for
24 hours, the first available point of each day for 14 days, and the first
of each week for two calendar months, clamping month ends. Expire only
after the last applicable tier. Persist the bucket selection with the root
and keep high-water marks after deletion. No duplicate points after restart,
no synthetic points for time spent off and no immediate recreation after
pressure trimming. Manual snapshots stay available with an invalid clock.

Use monotonic timers for wakeups and group commits. `kurafsd::now` currently
falls back to epoch. Distinguish invalid RTC from real time. Suspend timed
creation and expiry while invalid or regressed, log one transition and
resume at a valid new bucket. A large forward jump must not immediately
erase history. Propose suspending expiry for jumps beyond 24 hours until
the clock has remained consistent for a full hour, including after boot.
Pace expiry. Persist the decision so reboot cannot bypass the wait.
Clock changes never dictate block ownership. The pre-update API captures
`sys`, `usr`, `applications` and `etc` in one protected set. No updater
or new system update behaviour ships here.

**Durable events.** Keep the newest 10,000 single-line records at
`/var/state/kurafsd/events` behind a private service-owned view. The parent
is publicly readable today. No raw owner paths in public logs. Store the
authoritative event with its transition using bounded records. Render the
file from those records so logging cannot trigger itself. Include stable
sequence, operation, actor, target, time validity, result and reason.
Record trims, shortened keeps, damage, cleans and purge phases. Leave room
for Stage 6 repair and scrub. Do not put secret file contents in an event.
Serialize owner notices separately from ring retention. Deliver after
authenticated console or graphical login, with acknowledgement and retry
by ID. Reserve room for required notices before accepting a clean. Coalesce
repeated health warnings and expose dropped diagnostic counts.

**`WATCH`.** Authorise a bounded channel on a readable and searchable
live directory. Return a registration sequence. Emit create, remove,
change and rename with name and object identity after namespace visibility.
Within one directory include both names for rename. Across directories
emit removal and creation only to the correspondingly authorised watchers.
Do not leak another directory. Handle replacement of the target as well.
Watch events describe visibility. They do not acknowledge durability.

Register before scanning, enumerate with a revision, then reconcile queued
events after that revision. On a gap or stale scan restart. Reserve delivery
of an overflow marker as soon as the peer drains, even if no more changes
arrive. Coalesce until a successful rescan acknowledges a fresh sequence.
On permission loss, removal or restart invalidate the stream. Bound memory
per connection, UID and service. A slow watcher never stalls the writer.
9.11 H will still revalidate a bundle at launch.

## 8. Commands and authority

Ship `kura` as an ordinary `sumi-std` program in the boot set and the
normal command view. Use typed, size-bounded requests. Keep `/admin/homes`
and add `/admin/kurafs`. No client receives a raw disk handle. The server
resolves volume names and owners from trusted state. Default to the
caller's home for `snap`.

| Interface | Rule |
|---|---|
| `kura usage` and `kura volume list` | Pool totals and own detail. Redact private service names and other users' detail. Require `kura.usage` for other users' breakdowns. |
| `kura snap [VOLUME] [NAME]`, `--list`, `--info ID`, `--remove ID` | Owner manages their home. `kura.snap` for other eligible volumes. Report GUID, type, time, unique bytes, holds, pending removal and authorised purge trace. No manual removal of protected sets. |
| `kura quota NAME SIZE [--warn SIZE]` | `kura.quota`. Resolve the home UUID. Show existing use, effective limit and warning. Validate units, overflow and warning against limit. |
| `kura volume create`, `limit`, `reserve`, `remove` | `kura.volume`. Restrict create and remove to ordinary managed data volumes. Preserve system, home and service lifecycles. Require an empty, unpinned volume without snapshots or pending work to remove it. |
| `kura clean PATH…` | `kura.clean` per path. Show resolved path, owner, size, scope and recursive count. Remove the approved live entry. Existing snapshots remain. Report partial success across paths. |
| `kura clean --snapshots VOLUME [--before DATE]` | Same action bound to the exact eligible automatic IDs and exclusive UTC cutoff. No wildcards evaluated after approval. |
| `kura restore PATH` (M) | Historical access at each component and ordinary caller writes. Copy by default. Refuse destructive actions without guaranteed undo. No admin grant. |
| `kura purge --list DIR` and `kura purge [-f] PATH` | See §9. Limit listing to authorised historical entries. |

For a privileged operation use `privd` with `group=admin password=yes
remember=0`. Bind the single-use grant to requester, action, canonical
target, volume UUID, object and revision, options and the exact recursive
or historical selection. Escape labels and paths in prompts and logs.
Revalidate on consumption in the same writer transaction. Reject stale
plans on replacement, changed contents, new descendants, changed identity
or lost authority. For large operations bind an immutable plan by digest.
A displayed path string alone is insufficient authority. No remembered
admin approvals. The owner sees a private notice of each clean at next login.

## 9. Purge needs its own recovery protocol

**Authority to discard rewind history.** A rewind point covers the entire
pool. An ordinary user purging one file could otherwise remove another
user's crash recovery options. Keep the owner's right to purge their own
file when the operation is local. For the proposed whole-window fence,
require an additional, explicit scope in the `kura.purge` approval even
for an owner. Show the affected recovery window in the same box. If the
implementation always fences the entire pool, every such purge requires
this approval. This is a proposed change to the original owner-only rule.

**Proposed limit on the parent design's erasure promise.** Remove the exact
volume-relative path from live and retained trees, including deleted files
and replacements. Overwrite all exclusively attributable blocks Kura can
still identify at admission, including older kept views, inline bytes,
discarded metadata and their duplicate stripes. Kura cannot identify every
sector previously freed and reused, revoke previously delivered memory,
or erase a host snapshot, SSD remap or independent copy. Document this in
help and confirmation. A stronger physical guarantee would need a different
design. Do not silently downgrade an incomplete purge to success.

1. **Plan.** Resolve one path in the live, saved and still-recoverable
   trees. Include any active deletion work that could re-expose it or wait
   for that work to finish. Check ownership and access separately in each
   state, including descendants. Refuse ambiguous, inaccessible or
   incomplete plans. Other owners require `kura.purge`. Show the live
   target, recursive scope, affected point count, retained shared copies
   and loss of rewind history. Disclose only authorised names. Report
   known shared survivors without claiming to find independent byte copies.
   Default to No. `-f` skips only the ordinary confirmation. Refuse a
   held or pinned target, protected set, service or sealed volume.
2. **Prepare.** Serialize conflicting changes and reserve scratch,
   recovery, audit and wipe work. Persist an intent and quarantine before
   any exclusive address can be released. Fence normal allocation, trim,
   host refresh, rewind and new readers that could invalidate the plan.
   The existing `TY_PENDING` tuple records a range and flags, with no
   file identity. Keep provenance for pending ranges still attributable
   to a path, or include them via the saved trees that still name them.
   Reconcile existing pending entries with quarantine before release.
   Build replacement trees out of sight in bounded batches. Preserve all
   unrelated names, owners, data and copies. Repack modified metadata
   leaves into zero-filled buffers, without copying obsolete slack.
   Interrupted preparation can discard staging and return to the complete
   old state. No destructive write is permitted in preparation.
3. **Prove the survivor set.** Walk the proposed roots independently.
   Subtract all surviving physical ranges from the candidate wipe list.
   Respect complete extents, clone sharing, old chunk maps, metadata and
   pending entries. A physical address since reused for an unrelated
   allocation is never a wipe target. Unknown ownership, a blind slot
   or inconsistent mapping blocks progress. Rebuild indexes, quotas,
   retained memberships and live clone counts before publication.
4. **Publish and fence.** Commit the new roots, per-point trace (actor,
   path, time), fresh GUIDs for changed points, accounting, quarantine and
   durable operation phase together. Keep display names and original
   snapshot times. Invalidate affected incremental bases. Before the
   first overwrite, durably replace every old recent and timed slot copy
   that could make the old state selectable, including stale twins.
   Propose retiring the whole pre-purge rewind window for simplicity.
   A separate redundant maintenance record must interlock root selection
   with the published phase even if the latest slot is lost. Set and
   flush the interlock before publishing replacements. Resolve ambiguous
   phase records in maintenance mode without exposing a fallback root.
   Flush, reread and verify every position, with redundant current roots.
   A refusing position stops the operation. After publication only forward
   completion is allowed. No valid remaining slot may permit a normal
   mount that ignores the intent.
5. **Wipe and finish.** Zero each exclusive copy through its verified
   physical mapping. Flush and read back before advancing the durable
   cursor. A repeated batch targets the same quarantined space. Do not
   free it for allocation until no selectable work root could repeat a
   wipe on a reused address. Fence stale work slots again, then durably
   publish completion, accounting and audit. Clear the interlock last,
   after proving all selectable states safe. Only then return success.
   Preserve protocol metadata needed to finish until this last barrier.

Every open path, including host `sync_sys`, inspection, `open_at` and
future rescue, checks for unfinished work before selecting a writable
root. During the destructive phase only validated maintenance recovery
may write. Read-only inspection cannot expose fenced history. Reserve
independent progress storage so advancing a fence does not create an
unbounded chain of new work. A lost reply can be queried by operation ID.
A permanent fault can require offline intervention. State it plainly.

**Why purge cannot use ordinary birth arithmetic.** Suppose cuts 12, 15
and 18 share an extent. At 12 and 18 a surviving name uses it, while at
15 only the purged name did. The new holders are {12, 18}. A replacement
metadata node written today can also belong to a much older cut. Record
exceptional membership explicitly as sorted, non-overlapping cut ranges
per affected extent. Use these ranges for transfer, quota and unique
bytes, including later retirement of a surviving live clone. Future cuts
extend only the live interval. Remove exceptions when normal interval
logic is again exact. Never forge pointer births or introduce ordinary
per-snapshot reference counts.

**Release condition.** If the fence, disk-space bound, survivor proof or
restart protocol fails, keep purge unavailable and Stage 5 open. The
implementation plan requires a separate destructive-operation review.
