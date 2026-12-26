---
title: How a saved file survives an edit
description: Follow a write through two roots, then recover a directory across a power cut.
audience: internals
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "6c5852337340d6c2672585e664e4750476802dd0"
sources:
  - user-std/tools/src/bin/kura/client.rs
  - crates/sumi-proto/src/kura/recovery.rs
  - user-std/kurafsd/src/conn/recover.rs
  - docs/invariants.md
  - docs/internals/kurafs/assets/note.svg
  - crates/sumi-kurafs/src/data.rs
  - crates/sumi-kurafs/src/volume.rs
  - crates/sumi-kurafs/src/identity.rs
  - crates/sumi-kurafs/src/format.rs
  - crates/sumi-kurafs/src/lib.rs
  - crates/sumi-kurafs/src/pool/
  - crates/sumi-kurafs/src/pool.rs
  - crates/sumi-kurafs/src/alloc.rs
  - crates/sumi-kurafs/src/snapshot.rs
  - crates/sumi-kurafs/src/recovery.rs
  - crates/sumi-kurafs/src/tests/snapshot.rs
  - crates/sumi-kurafs/src/tests/snapshot/recovery.rs
  - crates/sumi-kurafs/src/tests/snapshot/recovery/room.rs
  - crates/sumi-kurafs-serve/src/tree/history/recovery.rs
  - crates/sumi-kurafs-serve/src/tree/history/recovery/
  - crates/sumi-kurafs-serve/src/tests/history.rs
  - user-std/sumi-recovery/src/guest.rs
  - user-std/tools/src/bin/kura/restore.rs
---

# How a saved file survives an edit

You save a version of `note`, change its first line and then ask for the old
line back. Which bytes survive if power fails during the edit? What if it
fails during recovery instead?

Assume familiarity with files, directories and tree traversal. We will use
reachability to predict the first answer, then combine two commits and a
persistent result record to predict the second.

## A file has two histories

Start with a tree whose leaves contain file data or pointers to it. A
**root** is the starting point for a traversal. To keep an earlier version,
retain its root. On a change, allocate fresh storage for the changed data
and rebuild the path back to a new root. Both paths can point into an
unchanged subtree. This is copy-on-write. Its space advantage depends on
how much the paths still share.

In KuraFS a **snapshot** keeps a volume view. The live view also incorporates
writes still in memory. A name resolves to an object within a particular
view. After a replacement, a new object can occupy the same name. Even a
write to the same object changes its data generation. So a path can start
a search, but cannot by itself identify what a reader reviewed.

A short `note` containing just `old\n` can fit inside a tree leaf. On commit,
a dirty first page in a file of at most 1,024 bytes becomes an inline item.
For a view of actual data blocks, enlarge the example to 8,192 bytes.
Fill the first four bytes with `6f 6c 64 0a` and the rest with `78` (hex).
Save a snapshot, then write `6e 65 77 0a` at offset zero without truncating.

![Two versions of note point to different first blocks and the same second block.](assets/note.svg)

**Figure 1. Two roots after one four-byte write.** The original root
reaches both old blocks. The new one reaches a fresh first block and
shares the second with the snapshot. Three distinct data blocks now
represent four logical block references. The drawing omits metadata paths
and any redundant copies.

The block numbers are one host observation, not fixed addresses. In the
[snapshot test harness](../../../crates/sumi-kurafs/src/tests/snapshot.rs),
start with `fresh()`, use `add` for one file in file volume 1 (the fixture
names it `a`), write the buffer at time `S` and call `save` with tag 11.
Inspect `vol_data` after saving and again after the four-byte edit and
commit at `2 * S`. The two addresses changed from (768, 769) to (770, 769).
The second pointer retained birth commit 1. Reading four bytes through
the snapshot still yielded `old\n` after the live read yielded `new\n`.

An **extent** maps a file offset to a run of storage blocks. In the
[volume tree](../../../crates/sumi-kurafs/src/data.rs) the extent key gives
the object, item type and byte offset. Its 96-byte value is a
[block pointer](../../../crates/sumi-kurafs/src/format.rs). The little-endian
address occupies bytes 0–7, the block count 8–9 and the birth commit 12–19.
Bytes 24–55 contain the checksum. These are offsets within the pointer.
The bytes of the file itself stay in their original order.

The write dirties page zero. The partial overwrite needs the remaining
4,092 bytes, so it first reads the old page. Readers of the live file can
see the change immediately. A snapshot reader follows the saved tree and
still gets the old bytes. At commit the dirty page receives new storage.
This example uses single-block extents. A write inside a 128 KiB extent
can instead dirty all 32 pages. Four edited bytes therefore tell us very
little about write cost.

### Cut power during the edit

Why can't the allocator spend the first block twice? Under
[K1 and K2](../../invariants.md#16-kura-phase-10), a kept root protects
reachable storage and the parent supplies the checksum used to verify a
block. Repair may restore the expected bytes to a bad copy. Purge can
erase only after dropping every kept root that reaches the block.
Ordinary edits have neither exception.

A **slot** is a 4,096-byte commit record. It contains a commit number,
the chunk and pool root pointers and a checksum over its first 4,064 bytes.
Follow K3 through a successful edit with no intervening commits.

1. Write data and changed tree paths. Flush them. Cut power before the
   slot write and reopening still selects the prior state. Written bytes
   with no published route to them cannot update a file.
2. Write the new slot. Before the second flush, a cut may leave a usable
   new slot or only the prior one. A submitted write alone gives no
   durability guarantee.
3. Flush the slot. After successful commit, reopening sees `new\n` at
   the live path. The saved view starts with `old\n` in all three cases.

This argument assumes functioning storage honoring flushes. Ordinary
service write replies can precede commit (K-C1). A lost reply also cannot
tell a client which side of a durability boundary the disk reached.

## Choose a tree transformation

Return to short, inline files. Each quoted string below ends in one
line feed, shown as `\n`. Start **each** operation from this same pair.

```text
Saved Projects/              Live Projects/
├── archive  "past\n"        ├── note   "new\n"
└── note     "old\n"         └── today  "keep\n"
```

**Figure 2. Inputs to the comparison.** Pairing names gives three cases.
Only the snapshot has `archive`, both have different versions of `note`,
and only the live tree has `today`.

**Warning.** Exact replacement removes live-only descendants, including
`today`. A recursive restore can destroy work even when its source contains
fewer names than its destination.

```text
Copy to unused Recovered/     Exact replacement       Default merge
Projects/                     Projects/               Projects/
├── note   "new\n"            ├── archive "past\n"    ├── archive "past\n"
└── today  "keep\n"           └── note    "old\n"     ├── note    "new\n"
Recovered/                                            └── today   "keep\n"
├── archive "past\n"
└── note    "old\n"
```

**Figure 3. Three independent outcomes.** Copy preserves the original
directory and recreates both saved files under a new name. Exact replacement
publishes the saved names and bytes at the original path. Default merge
adds only `archive`. It keeps the conflict and the live-only file. An
explicit conflict choice can instead select the saved file. Type conflicts
remain in place on merge.

The [folder planner](../../../crates/sumi-kurafs-serve/src/tree/history/recovery/plan/folders.rs)
builds bounded ordered maps of relative names. Directory enumeration positions
would pair unrelated entries after an insertion. Sorting paths puts parents
before children, so a creation can refer to an earlier action that makes its
parent. For removal, children must leave before their directory. Inserting
N keys into a balanced map takes O(N log N) key comparisons. This estimate
excludes path lengths, payload comparisons, I/O and trial publication.
The library caps a job at 4,096 actions and 8 MiB of copied payload.
Quota and metadata costs may stop a much smaller operation.

## What makes a review valid?

The [command](../../../user-std/tools/src/bin/kura/restore.rs) selects
an operation. Its [client](../../../user-std/sumi-recovery/src/guest.rs)
requests a plan and later sends the operation ID, digest and consent flags.
The selected snapshot reader pins the source during review. It cannot
freeze the destination while someone reads a confirmation screen.

Consider reviewing exact replacement, then writing `six\n` over `new\n`.
The path and length still match. The [version identity](../../../crates/sumi-kurafs/src/identity.rs)
includes the volume UUID, object number and data generation, among other
fields. A changed generation therefore changes an input to the plan digest.

1. The [service](../../../crates/sumi-kurafs-serve/src/tree/history/recovery/plan.rs)
   binds the checked identities and destination into its proof. For a
   destructive job it checks home authority and binds the prospective undo
   number. Reading a saved path requires the applicable access checks (K6).
2. On application, `execute_restore` checks the request, operation ID,
   digest and required consent for losses and missing parents. It rebuilds
   the plan against live state. The old digest now fails with `BUSY`.
   Review the new target afresh. Cancelling before submission leaves
   the plan unapplied.
3. A matching plan with no actions returns unchanged. Otherwise the
   single writer calls [Pool::restore](../../../crates/sumi-kurafs/src/recovery.rs).
   A trial runs the job and checks quota before real publication. No
   competing call can intervene between this trial and publication.

## Why recovery can take two commits

A single atomic switch could publish the desired tree. But if it also
discarded the only copy of today's accepted writes, a mistaken replacement
could be irreversible. KuraFS first preserves the destination for any
job with removals and for every nonempty merge. Thus even Figure 3's
additive merge needs undo. A copy to an unused sibling skips this step.

**Preserve.** `run_job` computes a digest of the preimage, records a
prepared receipt and makes a manual snapshot of the destination home,
including changes accepted by the service but still in memory. An
application buffer that has never been written is outside that snapshot.
The writer reopens the disk through a fresh read-only pool and verifies
the commit, receipt, snapshot and preimage digest. A warm cache might
otherwise make a missing inline leaf look readable. If this check fails,
the writer cannot proceed to removal.

**Apply.** The writer verifies expected objects when removing names,
makes the planned entries and restores data. It commits the final receipt
with the change. A prepared receipt left by interruption never authorizes
automatic continuation on restart.

| Durable point at interruption | Live `note` after reopening an exact replacement | Evidence |
| --- | --- | --- |
| Before preparation, assuming the edit was committed | `new\n` | No receipt yet |
| Preparation only | `new\n` | Saved-only result with undo |
| Final publication | `old\n` | Completed result with undo containing `new\n` |

**Resolve.** Look up the operation ID with the original source path.
The service scopes the record by caller and source, then checks access
to the destination parent. While the receipt survives, the same bound
intent can recover the result without repeating the mutation. The library
retains up to 512 receipts. An inaccessible or expired result leaves
uncertainty. Inspect live state and current snapshots before any new
attempt. A past receipt cannot prove that a subsequently removable
undo snapshot still exists.

Item recovery advances the pool with a selected change. A whole-pool
rewind (K-L3) instead selects an earlier retained pool state, with
consequences beyond this directory.

## How much room a restore needs

A change needs room for more than its bytes. Every commit writes new copies
of the tree nodes, bitmaps and lists that it alters, and a commit that runs
out halfway stops the pool. So each call reserves the most metadata that it
could cost before it changes anything.

That most is far too much when many calls share one commit. Take the copy
of an 8 MiB file, which is 2,048 blocks written in 128 pieces of 64 KiB. Each piece
reserves about 60 metadata blocks, as if no other piece altered the same nodes.
Together they reserve about 8,000. The commit draws fewer than 30, its own trees included, because
all pieces lie side by side in a few leaves.

A restore therefore sets one ceiling for the whole job, in `reserve_job`.
The calls after it reserve only their file data, and the allocator refuses
any metadata block past the ceiling. The ceiling is a sum.

| Term | 8 MiB copy on a fresh 128 MiB pool |
| --- | --- |
| One call's worst case for each file or folder made or removed | 57 |
| Leaves for the extents, at 15 pages a leaf, and the nodes above them | 146 |
| Bitmaps of the chunks that can be written, and the nodes that name them | 110 |
| **Ceiling** | **313** |

The last term grows when free blocks lie scattered over many chunks. The
commit's own trees and the receipt have reservations of their own.

This sum is meant as a bound. In thousands of restores on random pools no
commit drew more, and if one did, the review would refuse before anything is
written. It is not a proof: the bitmap term counts waiting file data of the
destination's kind only. For a job of many items it
is generous, since it counts a thousand new files of one folder as if they
shared nothing. When the bound does not fit, a job of more than 16 items takes an
estimate of 128 blocks and 3 for each item. A smaller job reserves call by
call. An estimate can be too low, for example for a merge into hundreds of
large folders. The review runs the job to its end on a private copy
of the pool's state, so it finds that out. It answers that there is no
room, and nothing has been written. The same job passes on a
pool with room for the bound.

To decide whether the bound fits, `fits_normal` holds back the space that is
guaranteed to volumes, also that of the destination. A restore into such
a volume can therefore be refused in a small band of a few megabytes.

## Check the reasoning

Run these host tests from the repository root.

```sh
cargo test --locked --offline -p sumi-kurafs --lib tests::snapshot::recovery -- --nocapture
cargo test --locked --offline -p sumi-kurafs-serve --lib folders_merge_exact_and_undo_preserve_every_live_byte
```

The [file cut test](../../../crates/sumi-kurafs/src/tests/snapshot/recovery.rs)
replays each step and interrupts the simulated disk with seed `0x54a9`.
At the checked revision it observed 7 cuts before preparation, 15 prepared
and 2 complete. Its strings are `before` and `saved`. Every prepared or
completed case also checks the undo bytes. These counts describe one
trace, not probabilities. The [service test](../../../crates/sumi-kurafs-serve/src/tests/history.rs)
also changes a reviewed file, rejects the obsolete approval and checks
the displaced bytes after reopening.

The same question answers both failures. Which roots and records were
durable? Sharing protects the old first line during editing. A separately
verified undo root protects today's line when replacing it.
