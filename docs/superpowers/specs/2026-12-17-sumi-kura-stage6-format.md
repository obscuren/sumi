# KuraFS Stage 6 disk format and compatibility

17 December 2026 · Decisions Q1, Q7, Q9, Q19–Q23, Q26, Q34. This is a
design for the next writer. The baseline at `c6c61824` still writes
`0x0001_0005`. Apply [K1–K11](../../invariants.md), the
[Stage 5 layout](2026-12-15-sumi-kura-stage5-layout.md) and the
[purge interlock](2026-12-15-sumi-kura-purge-recovery.md) throughout.
The policy and safety rules below are required. The proposed encoding
and relocation algorithm are builder choices subject to fixture review.

## Compatibility boundary

Create fresh development pools. No in-place upgrade or implicit
reformat on open, recovery, image refresh or a failed compatibility
check. Incompatible revisions remain permissible until v2. Each requires
a distinct identifier, explicit diagnosis and old/new refusal tests.
Do not relabel an existing pool. An unsupported disk is never blank.

The development writer sets `FORMAT_VERSION` to `0x0001_0006` and requires
pool incompatibility bit 0 in every newly written slot. Since 6L-1 it also
requires bit 1, the installation record (below); a revision 6 pool without
it is refused, never upgraded (owner ruling Q10 of the 6J–6M questions). Verify that
the bit remains unassigned before encoding. Update the writer, readers,
purge recovery and offline checker together. Round-trip labels, both
rings and maintenance records on both architectures. Reject inconsistent
revision declarations, unknown mandatory features, invalid profiles,
noncanonical lengths, overflow and impossible ranges before mutation.
Preserve existing unknown read-only feature restrictions. Neither an
older fallback slot nor a request to rewind permits ignoring an unsupported
active format. Check both maintenance fences before selecting any root.

Keep 4 KiB blocks, little-endian fields, BLAKE3-256, logical addresses,
96-byte block pointers and the existing 1- or 32-block data extent
shapes. Never persist host pointers, enum layout or native-width sizes.
Pin exact record IDs, byte offsets, maxima, zero padding and malformed
fixtures in the codec change before enabling creation. Audit every
independent decoder, including stopped-image tools.

### 6F writer activation

All linked libraries, host tools and guests use revision 6. Unit tests
also default to revision 6. Run legacy unit tests with
`--no-default-features`. Cargo features cannot select the old writer
in a tool or guest. No in-place upgrade exists. Create a fresh disposable
image explicitly and keep existing development pools separate.

The [activation test](../../../crates/sumi-kurafs/tests/support/activation.rs)
uses a disposable 32 MiB disk through the public engine API. It locates
both service replicas by their durable bytes, verifies read-only
diagnosis and a deferred repair, drops the acknowledged repair write,
checks both ledger pages and reopens for live relocation. It tests
retained reads, surviving replicas, denied admissions and excluded
addresses by observing disk calls. This is short host evidence.
Guest journeys and long qualification remain outstanding.

For a partition of N blocks the two ledger pages occupy blocks 76 and
N−77, immediately inside the two maintenance guards. Exclude both pages
from purge staging, manifests, replay and wipe. Keep labels and rings at
their prior locations. The [ledger codec](../../../crates/sumi-kurafs/src/format/ledger.rs)
pins the byte layout, including its 72-byte header, up to 124 sorted
32-byte exclusions and final BLAKE3 seal. Start at generation one with
empty exclusions. Bind both pages to the label pool and the single device
agreed by the counting slots before deduplication. Recheck that identity
against the selected chunk tree. A torn page, mismatched pair, full ledger
or exhausted generation stops writable admission and destructive replay.
A matching nonempty pair requires proven ownership, readable bitmaps and
commit space before releasing due extents. Keep historical stripes readable
and exclude both stripes of each affected chunk from new allocations.

All revision 6 writable opens, including rewinds on an empty ledger,
require a complete ownership walk of the selected and surviving roots
before slot invalidation or pending release. Refuse blind positions,
unresolved holders, leaked allocations, live blocks marked free and
object counters that could reuse a live identity. With no exclusions,
an initially missing bitmap can be reconstructed in memory from the
same proof. Compare every bitmap that was readable at load even if a
later read fails. Reserve the reconstructed pages after release.

Revision 6 binds purge review and replay to BLAKE3 of the canonical sealed
first ledger page after verifying the pair. The manifest header stores this
digest at bytes 80..112, followed by zero padding. Revision 5 retains zeros
from byte 80 onward. Any change to the ledger invalidates the selection.
Staging and both manifest copies avoid excluded regions and holes in retired
chunks. A required wipe touching an excluded range prevents publication.
Recheck the ledger and the projected root before activating either guard
and before resuming destructive work.

Focused checks use disposable fixtures only.

```sh
cargo test --locked --offline -p sumi-kurafs --no-default-features --lib -- format_revision_and_required_slot_bytes volume_policy_ previous_revision_labels
cargo test --locked --offline -p sumi-kurafs --lib -- format_revision_and_required_slot_bytes volume_policy_ stage6_admission both_clear_fences required_feature_must_appear
cargo test --locked --offline -p sumi-kurafs --test writer_gate
cargo test --locked --offline -p sumi-kurafs --no-default-features --test writer_gate
cargo test --locked --offline -p xtask -- revisions_are_refused missing_gpt_signatures legacy_recognition
```

## Volume policy and placement

The revision 6 `TY_VOLUME` extension follows the warning field in
[volume.rs](../../../crates/sumi-kurafs/src/volume.rs). At
`o = 1 + name_length`, store `copies` at `o+305` as a byte (1 or 2),
sixteen bytes total for the extension with seven zero bytes followed by
a nonzero monotonic u64 policy generation. Total length is
`322 + name_length`. Reject wrap. Keep the volume ID allocator item
unchanged. Capture policy identity for staged work and check it again
at publication. Only authorized administration can change policy.

* New account and persistent service volumes default to two copies.
  Apply the same rule to host provisioning and guest creation. Ordinary
  homes, sealed system content and disposable storage default to one.
* SYSTEM and META remain DUP. Small inline data inherits metadata
  protection. Holes have no allocation. DATA accepts SINGLE or DUP.
  The chunk map in **each referring root** determines actual redundancy.
  Never infer it from today's volume policy or edit a shared mapping
  merely to change a policy.
* Extend [chunk placement](../../../crates/sumi-kurafs/src/chunks.rs)
  to reserve both full stripes together. Prefer opposite halves, require
  non-overlap and preserve space for future DUP metadata. Count only
  eligible physical runs after excluding holds, retired regions and
  reserves. Separation on one disk cannot survive whole-device loss.
* Require the selected policy for newly materialized data. A clone into
  a stricter policy must materialize insufficiently protected extents
  before publication or refuse. Preserve the stronger protection of
  already shared bytes. On insufficient room return NoSpace without
  publishing partial file changes or silently weakening protection.

## Conversion and accounting

A policy change governs future writes. An explicit conversion rewrites
live extents by copy-on-write, including an explicit downgrade before
reclaiming surplus copies. Keep prior snapshot and retained-root maps
intact. Revalidate object generation, source pointer, policy and holders
before replacing each batch. Changed objects require a fresh comparison.
Persist progress with the same commit as the replacements. Interrupted
or cancelled work leaves completed batches valid. Report coverage from
actual mappings and verify the final live set before claiming completion.
A policy reversal invalidates stale conversion work.

Extend [reservations](../../../crates/sumi-kurafs/src/alloc.rs) to track
SINGLE and DUP data separately. Charge allocated blocks multiplied by
stripe count and block size, once per physical allocation under the
existing Stage 5 holder and history rules. For example, a 32-block DUP
extent costs 256 KiB before metadata. One extra snapshot reference adds
no new data allocation. Preserve exemptions, manual catalogue costs,
dead-list settlement, detached trees and pending release. Count new and
old allocations during conversion until eligible release. Reconcile
independently against every mapped stripe, including unused capacity
inside allocated chunks. Keep logical length separate from charges.

Reserve bounded emergency capacity exclusively for approved recovery
operations. Persist the configured physical block budget and account
for outstanding recovery reservations across restart. Exclude it from
ordinary growth, conversion and delegated spending. Preserve the freeing
margin and delegated reserve independently. Prove a suitable temporary
allocation actually fits before starting. On exhaustion leave the source
intact and report incomplete recovery. Size the budget using measured
small-pool and fragmented relocation cases before enabling the writer.

### 6C emergency capacity

Revision 6 stores the recovery budget as a little-endian 64-bit count
of physical blocks at label bytes 52–59. Bytes 60–4063 stay zero.
Require exactly four times the label chunk size. Both label copies
must agree whenever both pass their checksums. Revision 5 keeps the
whole padding area zero.

For a pool of N blocks and chunk size C, reserve the interval
`[N − 256 − 4C, N − 256)`. This leaves a contiguous pair for a fresh DUP
data chunk and a second pair for DUP metadata. Exclude the interval from
ordinary map validation and placement, purge manifests, staging and
wiping. Compute the freeing margin and delegated system allowance on
the original data region. Count unspent recovery space in overhead and
report the full budget separately. Available physical bytes include
unused positions on both stripes of eligible ordinary DUP chunks.

On the minimum 32 MiB pool, a 128 KiB replacement with its metadata
reservation and commit allowance requires four new 256-block stripes
when no suitable runs remain inside existing chunks. That is 1,024
physical blocks (4 MiB). The [placement fixture](../../../crates/sumi-kurafs/src/tests/emergency.rs)
checks both a fresh and a fragmented allocator with alternating holes.
This bounds the first replacement step. It does not guarantee completion
of an arbitrary evacuation.

### 6F recovery claims

Only a verified live evacuation that ran out of ordinary space may
try the reserve. Let B be the first block of the reserved interval.
A complete chunk descriptor in the published chunk tree records the
claim, using the existing item encoding and a fresh logical index.

| Kind | First stripe | Second stripe |
| --- | --- | --- |
| SINGLE data | B | unused, encoded as zero |
| DUP data | B | B + 2C |
| DUP metadata | B + C | B + 3C |

No other mapping can cross into the reserve. Both data forms use B
and cannot coexist. Check all required stripes for overlaps and device
exclusions before borrowing. An earlier claim of the same kind can
supply unused positions only if every stripe is still healthy. Ordinary
allocation, including freeing operations, skips every claim on reopen.
The existing SYSTEM chunks must have room for this publication and
the next commit reserve. A claim cannot force a SYSTEM successor to
consume ordinary space needed for freeing operations.

Build the transaction in a private overlay. Check the real placement,
volume limit, bootstrap and metadata requirements before writing. Flush
and read back every new data and metadata range, then publish the new
root and read back each acknowledged slot before release. A failed
verification stops the writer. On restart a selected root owns exactly
the claims its map contains. An interrupted, unpublished allocation
confers no rights on a retry. Each prior root still resolves its own
mappings. Its reachable blocks stay held until normal release.

Report claimed physical stripes as a subset of the fixed reserve.
Exclude all their free positions from both ordinary capacity figures.
Charge used positions normally so that live, held and pending bytes
are counted once. The [pressure tests](../../../crates/sumi-kurafs/src/tests/repair_worker/evacuation/emergency.rs)
cover reboot, one excluded block on each stripe, refusal and an
interrupted write followed by a fresh retry.

## Persistent records

Proposed storage uses checksummed DUP metadata with distinct item types
and bounded pages. The table specifies semantic fields. Each job binds
to a pool UUID and unique operation ID. A commit number alone can be
reused after rewind. Bind progress to root identity and map generation
as well. Reject duplicate keys, invalid transitions and out-of-range
cursors. Progress can never authorize storage mutation on its own.

| Record | Identity and content | Restart rule |
|---|---|---|
| Integrity | Volume UUID, object identity, data generation, length, verified coverage, last complete verification time, repair outcome and damage ranges with expected checksum | Ignore stale positive evidence. Preserve unresolved findings until verified or retired with the object. |
| Scrub | Run ID, retained root and map identities, phase, tree key, stripe index, verified work, changes requiring revisit, completion time | Resume only proven coverage. Revisit changed and newly reachable allocations and both stripes. Restart uncertain sections. |
| Conversion | Volume, policy generation, target count, object and extent cursor, completed work and outstanding work | Recheck actual mappings and revisit concurrent changes. |
| Repair or relocation | Device UUID, old mapping, extent identity, expected checksum, destination reservation, phase and verification result | Rebuild authority from current ownership before retry. Never trust a cached good source. |
| Device quarantine | Device UUID, physical start and length, incident identity, reason, recurrence evidence and retirement state | Apply exclusions before allocation, including after rewind. Uncertain exclusions prohibit writes. |

Bound range tracking by coalescing or conservatively downgrading coverage
to unknown. Never discard unresolved damage as a successful verification.
Retain the private bounded Stage 5 event and notice schema separately.
The event ring can wrap without clearing a finding. Do not copy private
file bytes or credentials into job records. Include auxiliary records
in purge and service-retirement review.

A scrub establishes coverage for an identified cut. Include retained
maps, detached work and allocation reconciliation. Distinguish later
changes in status. Keep checkpoint writes from indefinitely extending
the same pass. Avoid a mandatory full history walk merely to show the
recovery menu. Bound memory by paging work and measuring geometry-sized
structures separately at 1 TiB.

### Revision 6 conversion jobs

Use one [pool item](../../../crates/sumi-kurafs/src/protection/record.rs)
per converting volume under key `(volume ID, 36, 0)`. Require the policy
read-only compatibility bit (16) and exactly 136 bytes.

| Bytes | Contents |
| --- | --- |
| 0, 1, 2 | Version 1, target copies (1 or 2), paused flag (0 or 1) |
| 3..8 | Zero |
| 8..24, 24..40, 40..56 | Pool, volume and operation UUIDs |
| 56..88 | Original selection digest |
| 88..96, 96..104 | Policy generation and start commit |
| 104..112, 112..120 | Last replaced object and logical byte offset |
| 120..128, 128..136 | Completed extents and their full logical block bytes |

Integers from offset 88 are little-endian u64. Compute BLAKE3-256 over
the ASCII bytes `KuraFS conversion v1`, pool and device UUIDs, little-endian
u64 commit, then encoded pool and chunk root pointers, in that order.
Bind the operation to the exact preview before starting. Reject aliases,
a missing or detached volume and inconsistent policies in every root.
A new cursor has zero object, offset and counts. Count one replacement
per publication, including padding once per extent. A cursor can outlive
the file it describes. Measure outstanding work from current mappings.
The cursor cannot authorize sharing, replacement or a claim of completion.

Pause and resume update the item. Cancel and policy reversal remove it
without undoing published data. A reversal publishes the new policy and
removal in the same commit. A change to a lower copy count and a later
conversion to that count each require their own confirmation.

### Revision 6 scrub evidence

Use one [pool record](../../../crates/sumi-kurafs/src/scrub/record.rs)
under `(0, 37, 0)` with the policy read-only bit (16). Require 184 bytes.
Use little-endian u64 for counts, commit numbers and nanosecond UTC times.
A zero time or fully zero cut means unavailable.

| Bytes | Contents |
| --- | --- |
| 0, 1 | Version 2 and phase (active 1, paused 2, cancelled 3, failed 4, unresolved 5, clean 6) |
| 2..8 | Zero |
| 8..24, 24..40, 40..56 | Pool, device and operation UUIDs |
| 56..64 | Commit starting the current pass |
| 64..72, 72..80 | Last attempt and success times |
| 80..120, 120..160 | Attempted and successful cuts, each a commit number and 32-byte digest |
| 160..168, 168..176 | Verified logical blocks and finding count |
| 176..184 | Device ledger generation the successful pass confirmed, zero without a success |

Hash the ASCII bytes `KuraFS retained cut v1`, pool UUID, device UUID
and little-endian head commit with BLAKE3-256. Append each slot's
little-endian byte offset and full 4 KiB page in position order for
ring A followed by ring B. Missing or invalid observations prevent clean
completion. The successful cut describes the pass before its result
publication. Later foreground changes require separate verification.
A pass whose device ledger changed after the walk began cannot finish
clean. Exclusions in a later ledger generation than the recorded one
bring the next pass forward, including after restart. Exclusions an
earlier clean pass confirmed keep the weekly schedule. Version 1
records were written only by development builds of this branch and
are refused.

Publish active before scanning. Keep a paused operation across restart.
Resume or restart from zero verified blocks. Finish only after the whole
pass and its allocation comparison. An unresolved pass keeps any prior
success separate. A later fault during the same pass invalidates a clean
result even after its repair request leaves the queue.

### Revision 6 integrity evidence

Store unresolved per-file findings as one [pool item](../../../crates/sumi-kurafs/src/integrity/record/codec.rs)
per file under key `(volume ID, 38, object ID)`, with the policy read-only
bit (16). The value is 64 bytes, then 16 bytes per covered span and 64
bytes per unit, at most 1,024 bytes. Integers are little-endian u64
unless stated. Hold at most 256 rows per root.

| Bytes | Contents |
| --- | --- |
| 0, 1, 2, 3 | Version 1, flags, span count (at most 12), unit count (at most 12) |
| 4..8 | Owner UID, little-endian u32 |
| 8..24 | Volume UUID |
| 24..32 | Object ID, equal to the key offset |
| 32..40, 40..48 | Data generation and file length |
| 48..56 | Evidence revision, nonzero for any finding or marker |
| 56..64 | Last complete verification, UTC nanoseconds, zero unless dated |
| 64.. | Covered spans `[start, end)`, sorted and disjoint, then units sorted by offset |

| Unit bytes | Contents |
| --- | --- |
| 0..8 | Logical offset, a multiple of the extent size |
| 8..16, 16..24 | Extent address and birth commit |
| 24..56 | Expected BLAKE3-256 checksum |
| 56 | Extent blocks (1 or 32) |
| 57, 58, 59 | Bad, failed and repaired copy masks (bit 0 first copy, bit 1 second) |
| 60 | Damaged: 1 when no copy verified, else 0 |
| 61..64 | Zero |

| Flag | Meaning |
| --- | --- |
| 1 | Every copy of every byte verified |
| 2 | Incomplete: evidence was lost, recheck the whole file before reporting clean |
| 4 | A damaged finding was lost; requires 2 |
| 8 | A degraded finding was lost; requires 2 |
| 16 | ClockInvalid: a complete verification under an unknown or regressed clock; the time is then zero |
| 32..128 | Zero |

Store only the durable projection of a row. Coverage, the completion
time, repaired copies and resolved units stay with the mount, so a
revision 6 row has zero spans, a zero time, flags 1 and 16 clear, zero
repaired masks and a bad copy in every unit. A row with nothing
unresolved is removed. Readers reject any other value, a unit born after
the root's commit, duplicate or excess rows, and a row whose volume is
missing, not a file volume, named `service/…`, of a different UUID or
has not yet allocated the object. A pending home keeps its rows until
its removal.

The loss filter sits at `(0, 38, 0)` under the same bit. Require exactly
528 bytes: version 1, seven zero bytes, the commit that last published
the filter (from 1 to the root's commit), then 4,096 bits with at least
one set. Bit n is bit n mod 8 of byte 16 + n / 8. An identity sets bit
n = FNV-1a-64 over the volume ID (u64), volume UUID and object ID (u64),
modulo 4,096. A marked identity starts its next row incomplete, as in
the mount that lost its finding. Only collisions can mark an unrelated
file, and only as unknown.

The unsaved filter sits at `(0, 38, 1)` under the same bit:

| Bytes | Field |
|---|---|
| 0..8 | Version 1, then seven zero bytes |
| 8..520 | 4,096 bits, at least one set, mapped as in the loss filter from byte 8 |

Require exactly 520 bytes. It names identities with unresolved evidence
that no stored row held when its commit was made. Before writing its
trees, every ordinary commit adds each such identity, and each lost one
the loss filter does not show, then sets the bit; an ordinary commit
never clears one. If the pool has no room for that one item, the commit
proceeds without it and the next commit retries, so findings recorded
since the last write of the filter are not named until then. A purge
names them in its own commit from the live table, and its reload keeps
the live table. A health publication (below) grows it in the same way,
but without room the publication fails as a whole. Other maintenance
publications never write the filter.
Open adds the filter to the loss filter, so a restart cannot improve
health (design Q3), and the next checkpoint saves the loss filter.
Every checkpoint commit sets the unsaved filter exactly, and removes it
when nothing is unsaved. Only an identity with a finding, a marker or a
stored row is ever queued for a checkpoint or named; positive evidence
never is.

The known-fault mark sits at `(0, 38, 2)` under the same bit:

| Bytes | Field |
|---|---|
| 0..8 | Version 1, then seven zero bytes |
| 8..16 | The commit that set it, from 1 to the root's commit |

Require exactly 16 bytes. It names nothing. It records that the pool knew a
fault no stored row carries: a refused repair; a metadata or snapshot-read
fault observed since the mark was last written; a repair request of any
kind still pending when a rebind of the queue drops it (an ordinary commit
counts every pending request, since its own rebind drops them; a rebind after
a checkpoint publication leaves it for the next commit); a live finding no
stored row held at that commit; a fault the live table could not hold; or a
finding that left the live table unresolved because its file was rewritten,
given a new owner or removed, or was retired with its volume or a purged
object, while an older root may still hold the damaged block; or a completed
`kura check` whose result was not clean (owner ruling 2026-12-19). Lost evidence
alone never sets it. Every ordinary commit, and a purge's, sets it when such
a fault is known and no mark stands (one a clean scrub already covers no
longer stands); an ordinary commit never clears or moves it, and only when
the pool has no room for the item does the commit proceed without it, the
next commit retrying. Checkpoint publications carry it the same way,
counting the row they save as saved. Health publications (below) set it
the same way, but never retire or move it, and without room fail as a
whole. A clean scrub of a cut at or after its
commit covers it: readers then treat it as absent, and the next checkpoint
removes it. A verified repair does not. A clean scrub whose repair epoch
never changed during the pass, commits during it included, also discharges
the per-copy findings of every live row (never coverage, a completion or an incomplete marker), and
the checkpoint then saves or removes those rows as for any changed finding.
The service commits for an unwritten mark (at a stop, any pending repair
request included) at a clean stop and through its
background commit timer. While it stands the pool reads degraded,
across restarts (design Q3). Setting or removing it never changes the
repair queue, the repair epoch or the scrub record.

A bounded maintenance checkpoint reconciles one identity per commit
through the maintenance publication. It waits while repairs are pending,
never touches the repair queue, epoch or scrub record, and reads one
inode. It publishes the filter first when a finding was lost, including
one whose bit was already set, and when the rows are full. Open restores
the rows and filter of the selected root and reviews every restored row
once. Rows follow their commit: a rewind drops findings saved after the
selected root. Clear a finding only with matching evidence. A new data
generation, a partial rewrite included, or a new owner of a file with an
unresolved finding keeps a bare incomplete row (flag 2, no units) for
the current identity until a whole verification: every copy of every
unit of that generation read back clean on one unchanged cut. The old findings never
pass to it, and it never starts clean. Open applies the same rule to a
restored row whose identity no longer matches, and a row the live table
lost stays as stored or becomes such a marker. An unlink,
a purge and a volume removal retire rows in their own commit. For an
unlink, the commit removes the row of every object whose inode it
deleted, before writing its trees; if the pool has no room for that, the
row stays queued and the next checkpoint retires it. Purge
review wipes both copies of every pool leaf that held a selected
object's row in any kept root. Service volumes never have rows. A clean
scrub whose cut is at or after the filter's commit retires the filter;
a whole verification of one file never clears a bit, which other
identities may share. A finding with no commit after it is lost at an
unclean stop, as the repair queue is, and a read or scrub finds the
damage again.

### Revision 6 health events

Health events (design Q9–Q10) reuse the
[Stage 5 event ring and notice queue](2026-12-15-sumi-kura-stage5-layout.md#retention-and-event-records),
items 29 and 30, under the same time feature bit. They add reason codes
16 to 22 to the 64-byte event, written only by revision 6. A reader
without them rejects the entry, as for any unknown reason; there is no
in-place upgrade (compatibility boundary).

| Code | Reason | Owner field | Notice | Ring text |
|---|---|---|---|---|
| 16 | Scrub verified | `u32::MAX` | None | verified |
| 17 | Metadata repaired | `u32::MAX` | None | verified |
| 18 | File repaired | File owner | Owner, with the file's identity | verified |
| 19 | File damaged | File owner | Owner, with the file's identity | warning |
| 20 | Health alert | `u32::MAX` | None | warning |
| 21 | Repeated damage | `u32::MAX` | None | warning |
| 22 | Read-only | `u32::MAX` | None | warning |

A health event names no file. Readers reject any other shape: actor
`u32::MAX`; owner `u32::MAX` exactly for codes 16, 17 and 20 to 22, and a
real UID (not `u32::MAX`) for 18 and 19; zero volume (bytes 32..40) and
zero target (48..64); time zero for an unknown clock or a valid UTC time
from 2000 below `u64::MAX`; bytes 25..32 zero; and `number` (40..48)
equal to the commit that published the entry, from 1 to the root's
commit. A revision 5 build never writes or accepts these codes.

Only codes 18 and 19 have notices. A file-health notice is the 64-byte
event, byte for byte the ring entry of the same sequence, then exactly
40 bytes naming the file to its owner (owner ruling 2026-12-18), so a
notice is 104 bytes:

| Bytes | Contents |
|---|---|
| 64..72 | Volume ID, nonzero |
| 72..88 | Volume UUID, nonzero |
| 88..96 | Object ID, nonzero |
| 96..104 | Data generation the event was about (may be zero) |

Readers reject a missing, shorter or longer suffix, a zero field above, a
path in place of the identity, a notice for codes 16, 17 or 20 to 22,
and a key whose UID or sequence differs from the event. Stage 5 notices
keep their own rule (an optional path of at most 160 bytes). No path is stored
anywhere ("Never place raw private paths or contents in public
diagnostics"). The service resolves the identity to the owner's current
path at delivery ("Resolve paths under current rights"). The identity is
not checked against live volumes at open: a removed volume, a UUID that
no longer matches its ID or a missing object makes the file unresolvable,
and delivery then needs a fallback text, never a refusal, so a queued
notice always reaches its owner and can be acknowledged by sequence.
`kurafsd` delivers it as a `kura::NOTICE` of kind 18 or 19 with number
zero and the path as the detail: found by a bounded walk from the
volume's root through directories the owner may read and search now,
with control, bidi and other invisible characters escaped as `\u{…}`,
a backslash as `\\` and a middle dot `·` (the panel's field separator) as
`.`. A path over 160 bytes keeps the head of its directory, cut back to a
`/`, then `/…/` and the whole name (`/home/me/…/name`); a name too long
for that becomes `/…/` and the name's start and end around a second `…`,
so its extension shows. The fixed text `(file no longer reachable)`
stands for a file that is gone, out of the owner's reach, in a removed
or replaced volume, or past the walk's bound (512 directories or 16,384
entries). The
detail never contains a control character, so every queued notice passes
`Notice` validation.

A recorder admits a file event only for a live, ordinary file of a file
volume (never `service/…`, K9) whose current owner is the given UID.
One notice names one file, so a pending notice for the same owner,
reason, volume and object covers a repeat, whatever its generation.
Other events coalesce with the ring's latest entry of the same reason
and owner: within one UTC hour for a valid clock, and for an unknown
clock only with another unknown-clock entry fewer than 64 commits back.
Each coalesced call adds one to the suppressed diagnostics count. File
notices stop at half the queue (4,096) and at 64 per owner, so Stage 5
notices keep room. Beyond either limit the notice is dropped and counted,
and the ring entry is still written (or coalesced): an unrecoverable file
leaves an administrative alert even under notice pressure. A recorder
may add events it could not keep to the same count in its next health
commit (`record_health_counting`); `kurafsd` counts there the events it
gave up when more than 64 were waiting. A file event the recorder refuses
(service storage, a file gone or of another owner, or an inode it cannot
read) leaves no entry; `kurafsd` then records code 20 for a refused code 19.

A health event publishes one maintenance commit. It is refused with
`ReadOnly` or `Failed` when the pool cannot be written, with `Damaged` or
a disk error when a file event's inode cannot be read, and with `Busy`
while repairs are pending (a request being proven still counts) or the
pool is not settled: a preview, uncommitted changes, background work
(snapshot drains and released ranges), a queued submission or
audit write, a rebuilt space map or a due shortening not yet committed,
held space, or a ring that is blind until its next commit. It never
touches the repair queue, its epoch or the scrub record, so it earns no
scrub credit (K-M1). Acknowledging a file-health notice publishes the
same way. Both times are the caller's: the event's time and the commit's
are validated UTC nanoseconds (in `kurafsd`, the shared `Wall` stamp,
zero when the clock is unset or behind), never the raw clock, and a time
behind the ledger's high water reads as unknown. A read-only transition
recorded later keeps the time of its first observation as the event's
time, while its commit is dated when it is made. An event reserves from
the normal allowance; an acknowledgement alone only removes a notice, so
it and what it carries reserve from the freeing allowance, and a full
pool can still take it.

A health publication also carries the two pool-level integrity items as an
ordinary commit would, so a restart after a durable event never shows a
pool healthier than that event (design Q3): it sets the known-fault mark
at `(0, 38, 2)` at its own commit when a fault is known and no mark stands,
and adds every unsaved identity, and every lost one the loss filter does
not show, to the unsaved filter at `(0, 38, 1)`. It never moves or removes
the mark (only a checkpoint retires a covered one) and never shrinks the
filter (only a checkpoint sets it exactly). As nothing is pending, the
commit's rebind drops no request, so no dropped request is counted. If
the pool has no room for either item the whole publication fails with no
space and nothing is written; the caller retries later. Health events use
items 29 and 30 only and never item 38, and an integrity row or filter
never names an event.

Events and notices follow their root like integrity rows and the mark: a
rewind drops those published after the selected root, and a purge keeps
them. Object IDs are never reused within a volume (`next_obj` only grows,
and a rewind that could reissue one also drops every notice naming it),
and a volume ID reused for another volume has a different UUID, so a
notice's identity never resolves to a later, different file. When the pool cannot be written, the
service shows the system-wide read-only warning from memory and records
code 22 once writes are possible again, dated at its first observation
when that time is still valid.

### Pool alerts (ALERT)

Immediate pool alerts (owner ruling 2026-12-19 (a), K-I4) are a wire
contract only: nothing about them is stored on disk, so a restart starts
a new run with an empty ring and a fresh rate limit. `kura::ALERT`
(0x1128) is accepted only on a stamped personal `/home` connection, as
`NOTICE` is. All integers are little-endian; every message has a fixed
size, with no string or list. 6I-11a builds the wire and the event
source, 6I-11b the audiences and the routing in `kurafsd`, 6I-11c the
clients; guest evidence is owed on qualification row I07. Damage alerts
go only to administrator sessions (owner ruling
"Admins only": a session `privd`'s `kura.maintenance` rule matches on
its stamp); Degraded, ReadOnly and Stopped go to every session. Each
audience has its own instance, sequence and ring, so a
non-administrator never sees a gap, an early `lost` or a shorter replay
left by a hidden alert. The wire is the same for both.

| Message | Body | Bytes |
|---|---|---|
| `Wait` (client) | instance u64, after u64, notices u64, flags u8 | 25 |
| `Wake` (service) | instance u64, latest u64, notices u64, lost u8, has alert u8, then the alert if any | 26 or 50 |
| `Alert` (in a wake) | seq u64, pool u8, class u8, state u8, read-only u8, utc u64, suppressed u32 | 24 |

- `flags` bit 0 is `NOWAIT` (answer at once); other bits are refused.
  Instance zero registers and must carry zero `after` and `notices`.
- `class` is 1 Degraded, 2 Stopped, 3 ReadOnly or 4 Damage; 0 and 5 to
  255 are reserved and decode, so clients ignore what they do not know. `state`
  is the public `PoolState` byte of the `Health` row (1 to 5, others
  refused), and `read_only` must be set for read-only, stopped and
  unavailable, as there. The service sends `pool` 0; decoders accept
  any value. `seq` is never zero. A Damage alert with a nonzero
  `suppressed` is refused.
- A wake's `instance` is never zero, an alert's `seq` is at most
  `latest`, and `lost` needs an alert. Booleans are 0 or 1. `instance`,
  `latest` and `seq` are those of the caller's audience: `latest` is the
  newest sequence in that audience's feed, which counts Damage alerts
  only for administrators.
- `notices` in a wake is the caller's own count of recorded file
  notices; it says only "fetch through `NOTICE`".

The service answers a wait at once when the instance is zero (no
replay), when it is another run's or another audience's (the caller's
audience changed) or its `after` is beyond the feed's newest sequence
(all from the oldest alert the caller's feed keeps), when an
alert after `after` is kept (the oldest such, `lost` if any after
`after` was overwritten; the ring keeps 16), when the caller's count is
above `notices`, or for `NOWAIT`; otherwise it parks the wait, one per
connection and at most 8 per uid (more answer `BUSY`). At most one alert per class per
pool is emitted per hour of monotonic time; a repeat inside the hour is
dropped, never emitted later. Repeats of Degraded,
ReadOnly and Stopped are counted in the next alert's `suppressed`; a
Damage alert's `suppressed` is always zero, as a count of damage would
tell users about other users' files. The one exception to the hourly
limit is a failure: it emits one Stopped per start, even inside the
hour, before the service exits.

### Installation record (6L-1)

Owner rulings of 2026-12-19 (6J–6M questions): Q10 a feature bit, not a
revision bump; Q11 a trial is a separate sealed system volume plus a
default pointer in this record; Q12 promotion is explicit (`kura system
keep` under `kura.maintenance` approval, or a rescue action), never a
detected "startup succeeded"; Q13 a rewind to a root older than
provisioning completion is refused. The record lives outside every
rewindable tree, so a rewind can neither revive a consumed trial nor
forget provisioning. The [codec](../../../crates/sumi-kurafs/src/format/install.rs)
pins the bytes; the [engine API](../../../crates/sumi-kurafs/src/pool/install.rs)
reads and writes it.

**Geometry.** For a partition of N blocks the two copies occupy blocks 77
and N−78, one block inward from the ledger pages (76 and N−77), which sit
inside the maintenance guards (75 and N−76). Both are below the data region
(256) and above its tail. Labels, rings, guards and ledger keep their
places. The purge scratch region (manifests, staging and wipes) now starts
above block 77: its exclusive lower bound moved from the ledger page to the
first record copy. The upper copy lies above the emergency reserve, which
already bounds scratch from above.

**Bit.** Pool incompatibility bit 1 (`INSTALL_INCOMPAT`, value 2). `Pool::format`
writes both copies with the guards and the ledger, before the rings, and
every slot it or any later commit publishes carries bits 0 and 1. A reader
requires both in every counting copy. When no counting copy carries bit 1
and the slots would otherwise be supported, every open (`open`, `open_at`,
`ReadOnly` and `ReadWrite`, inspection and diagnosis) answers
`OpenError::PredatesInstallRecord` after reading only the label, guards
and ring, and writes nothing. Its text: "the pool predates the
installation record (KuraFS 6L-1, pool feature bit 1) and must be
recreated; it is left untouched, and no tool upgrades or recreates it on
its own". `cargo xtask` appends how to recreate it: move it to a safe place
first, then put a new pool at its path (`cargo xtask kura-image`, with
`--arch aarch64` for an ARM disk, writes one under `target/sumi` to copy
there; a launch that makes its own disk makes a new one), and
maps it to its unsupported class, so `keep_disk` and `make_image` refuse
without completing maintenance or archiving the file. `kurafsd` treats it
as no pool (another version, R73). Bit 1 on some counting copies only is
`Unsupported`, as for any missing required bit.

*Read-only diagnosis of old pools: refused.* An incompatibility bit is by
definition required to read. Admitting record-less pools read-only would
need a second engine mode for a disposable development population, and a
rescue view that silently lacks the trial and provisioning state. Copy
data off an old pool with a build from before 6L-1.

**Copy v1** (little endian, 4096 bytes):

| Bytes | Contents |
| --- | --- |
| 0..8 | `KURAFS\0I` |
| 8..10 | Record version 1 |
| 10 | Trial: 0 none, 1 armed, 2 consumed |
| 11 | Flags: bit 0 provisioned, bit 1 default system, bit 2 fresh installation (6M-3a, never beside bit 0); other bits zero |
| 12..16 | Zero |
| 16..32 | Pool UUID (the label's) |
| 32..40 | Pool blocks (the label's) |
| 40..48 | This copy's own block (77 or N−78) |
| 48..56 | Generation, from 1, plus one per change |
| 56..72 | Installation identity, nonzero (`FormatOptions::install_uuid`, fresh entropy) |
| 72..88 | Default system volume UUID: nonzero with flag bit 1, else zero |
| 88..104 | Trial system volume UUID: nonzero unless the trial is none, else zero |
| 104..112 | Provisioning-complete commit: zero unless flag bit 0 |
| 112..4064 | Zero |
| 4064..4096 | BLAKE3 of bytes 0..4064 |

A trial needs a default and never names it. Decoding requires the exact
canonical encoding for the copy's own block, which checks pool, size,
address, zero fields and padding together; a bad seal is `Checksum`,
anything else `Decode`. A copy read from the other location, another pool
or another size is refused.

**Selection.** After the guards and the ring, before any tree: two equal
copies are the record; two valid copies whose generations differ by one
give the newer; one valid copy (the other damaged or unreadable) gives it.
Two valid copies with one generation and two meanings, or a gap above
one, are `Damaged` (`Decode`) at block 77; both copies bad is `Damaged` at
block 77 with the first copy's kind. A provisioning boundary above the
newest counting root contradicts the ring and is `Damaged` too. A
read-only open never writes; a writable open rewrites each stale copy from
the selected record after the ownership checks and before any rewind,
flushes, reads it back and reports `Event::Repaired` at that block.

**Writing.** Every change re-reads the guards and both current copies,
which must equal the canonical encoding of the record in memory, before
the first write (`ReadOnly` otherwise, nothing written). It encodes both
new copies with generation plus one (`ReadOnly` at exhaustion), then
writes block 77, flushes and reads it back, writes N−78, flushes and reads
it back, and reads 77 again. Any failure after the first write fails the
pool; the next open selects whichever whole copy survived, and both
possible answers are complete records. A change returns only after both
copies are durable.

**Changes.** `set_default_system` (a committed sealed volume; refused
while a trial is armed or names it), `mark_provisioned` (once, at the
newest durable commit, refused while changes are uncommitted),
`arm_trial` (a committed sealed volume other than the default; needs a
default; refused while one is armed; replaces a consumed one),
`consume_trial` (armed to consumed, returning the system to boot once;
nothing armed writes nothing), `promote_trial` (consumed becomes the
default, the selector clears) and, since 6L-3, `discard_trial` (armed or
consumed becomes none, the default unchanged; no trial is refused,
writing nothing). 6L-3 adds no state and changes no byte: the trial
selector keeps its three values. A boot supervisor that hands off only after
`consume_trial` returns can never start a trial twice, through any cut.

**Rewind.** `open_at` in `ReadWrite` to a commit below the provisioning
boundary answers `OpenError::Ineligible` before reading a tree or writing
anything, so `drop_newer` is never reached for it. The boundary itself is
eligible and survives the rewind. `ReadOnly` `open_at` of an older root
stays available for inspection and preview. Commit numbers recur only
above the boundary, since no rewind may go below it. Since 6L-2 a writable
rewind also keeps the record consistent with the root it selects
("Retained systems (6L-2)" below).

**Fresh installation (6M-3a).** Flag bit 2 marks an explicitly initialized
fresh installation that has no first administrator yet. Only
`Pool::format_fresh_install` sets it; `mark_provisioned` clears it in the
same change that records the boundary, and no other change touches it, so a
cut leaves fresh or provisioned, never both and never neither. Fresh beside
bit 0 is refused like any malformed copy; a copy without bit 2 (every record
written before 6M-3) is not fresh, and a build from before 6M-3 refuses a
fresh copy as an unknown flag. While the flag is set, `open_at` in
`ReadWrite` of any root but the newest answers `OpenError::Ineligible`
before reading a tree, and the rewind preview gives every other root the
reason `AwaitingFirstAdministrator`. No byte layout changes and no feature
bit is added.

### Retained systems (6L-2)

The record's bytes are unchanged; its pointers gain these meanings. The
[engine](../../../crates/sumi-kurafs/src/pool/system.rs) implements them.

**Names.** The first sealed system volume is named `sys`. A system staged
next to it is named `system/` followed by its uuid in 32 lowercase hex
digits. Names never change, so after a promotion `sys` can name a retained,
non-default system; only the pointers say which system is the default or
the trial.

*Owner ruling 2026-12-19 (K-L2, ruling 9):* names never change (the engine
has no volume rename, and a rename would live in a rewindable tree), so
`sys` stays `sys` after a promotion.

**Which system a start serves.** In order: (1) the trial this start
consumed, given as the `StartedTrial` token `consume_trial` returned (made
only by the engine, neither copied nor cloned), whose uuid must equal the
record's consumed trial; (2) else the default pointer. A record that names
no default serves nothing: `SystemError::NoDefault`, checked before the
trial, at every root and whatever `sys` is. A name never chooses the
system, so `sys` is not served by name. Such a pool (a disk made before
6L-2, or one cut between `make_image`'s commit and its
`set_default_system`) must be recreated, and the error says so. The rule
that applies must name the one live volume with that uuid, sealed,
committed in the newest durable root and attached; anything else is a
typed error, and no later rule is tried. A
consumed trial is served only to the start that consumed it: the record
keeps it consumed until it is promoted or replaced, and a later start,
which consumes nothing, gets the default, so a trial boots once. Since
6L-2b the first `kurafsd` start of each boot asks this and serves the
answer as `/sys`; a restart within the same boot asks
`Pool::system_to_serve_again` instead, which serves the system the boot
started with again from a latch `init` keeps in memory for the boot (so a
consumed trial is served again within its boot, never in a later one:
invariant K-L2 "Serving"). A no-default pool is not served at all: the
start reads the record (`read_install_record`, nothing written) before it
writes anything and stops. Nothing in this format changed.

*Owner rulings 2026-12-19 (K-L2, rulings 1, 2 and 10):* a start passes the
trial it consumed as a `StartedTrial` token (1; a rule reading the record
alone would serve a consumed trial on every start); no later rule is tried
when the one that applies names something unusable (2; fail closed: a
broken trial or default never falls back to the default or `sys`); and a
pool with no default is not served (10). The owner chose 10 over the
proposed rule that served `sys` by name on such a pool, so a name in a
rewindable tree never chooses the system, consistent with the recovery
spec's "a pathname or a record in a rewindable tree alone cannot authorize
a trial or first boot" and with this spec's own reason for refusing
rewinds below.

**Protection.** Removing the default, an armed or consumed trial, or (while
no default is set) the sealed `sys` is refused (`Busy`) before anything
changes.

*Owner ruling 2026-12-19 (K-L2, ruling 7):* the sealed `sys` of a pool
with no default is protected like a default. Such a pool serves nothing
(ruling 10); the protection is harmless and keeps the disk as it was made
until it is recreated.

**Rewind.** A writable `open_at` below the newest root, after the
provisioning check: the selected root must hold the default system (a
committed sealed volume), else `OpenError::Ineligible` before anything is
written. The record keeps no earlier default, and falling back to a name
in a rewindable tree would let that tree choose the system, so the target
is refused ("refuse such a target if the transition cannot be
reconciled"). With no default set there is nothing to keep, and the rewind
is not refused for it: such a pool is unservable whatever the root
(`NoDefault`, ruling 10), and a rewind does not make it worse.
`Pool::rewind_refusal`, asked on a read-only `open_at` of the
target, previews both refusals (the provisioning boundary and the default)
for that root.

Making another system the default first can bring a refused root back
within reach, but only through the newest root: `set_default_system` and
`promote_trial` accept only a system committed there, and the default
cannot be removed from it. So on a pool with a default, a root below the
newest can be opened writably only if it is at or above the provisioning
boundary (Q13) and some uuid names one committed, attached sealed system
volume in both that root and the newest root. This is necessary, not
sufficient: that uuid must be the default when the open runs. When the root
already holds the current default, the record refuses nothing, even with a
trial armed (the open disarms it, although `set_default_system` answers
`Busy` while one is armed). Otherwise `set_default_system` can name the
uuid while no trial is armed and it is not the consumed trial, and
`promote_trial` can make a consumed trial that both roots hold the default.
With a trial armed and the default missing from the target, neither can
until the trial is gone: since 6L-3 `discard_trial` clears it (then
`set_default_system` can name a system both roots hold), and before that
only a start that consumed the trial or a writable rewind to an
intermediate root that holds the default, discarding the history above
that root, could. On a pool with no default only the boundary refuses, and no root is
served. Once no uuid names a system in both roots, a pool with a default
can open that root only read-only. The tools that make systems give each a
fresh uuid, so in practice that happens when the last system the root holds
is removed from the newest root, for example the previous default after a
promoted trial replaced it. The owner should know this consequence (K-L2,
gaps).

Then, after a stale copy is repaired and before any newer slot is dropped,
the trial is reconciled as one record change (the write order above),
written before the slots are dropped: an armed trial becomes none (an old
unconsumed selector must not start a trial, and the record cannot tell one
armed before the root from one armed after it); a consumed trial whose
system the root lacks becomes none; a consumed trial the root holds stays.
A cut before the slots go leaves the newest root with the trial disarmed,
never the older root with an armed trial. An open at the newest root, and
any read-only open, reconciles nothing.

*Owner rulings 2026-12-19 (K-L2, rulings 3, 4, 5 and 6):* refusing a
target without the default rather than falling back (3); disarming every
armed trial, whenever it was armed (4); keeping a consumed trial whose
system the root holds (5); and writing the record before the slots are
dropped (6).

### System manifest (6L-3b)

Owner ruling 2026-12-19: "Compatibility check: add one to `kura system
try`, and to any trial choice, before the Stage 6 merge." Its scope is
the coordinator's recommendation, to which the owner answered "Agree with
your recommendations": "Offer or boot only sealed systems for this
architecture whose pool format and feature bits this system can read, as
the recovery spec requires. Refuse others with a clear message."
(invariant K-L2, "Compatibility"). Every choice this section makes that the
owner has not seen is listed in the stage 6 plan
(docs/superpowers/plans/2026-12-17-sumi-kura-stage6-plan.md), "Rulings the
owner has not yet seen (6L-3b)", with the amendments of its "Clean-up wave
A". A sealed volume recorded nothing of the kind
(`etc/image` is the one fixed line `stdfs` checks), so each system says it
in a file in its own tree, `etc/system` (`MANIFEST_PATH`,
crates/sumi-kurafs/src/format/system.rs). It is a file, not a pool
structure: no feature bit, no format change, and an older engine ignores
it.

**Stage 7D amendment (D31).** The [current manifest](../../../crates/sumi-kurafs/src/format/system.rs)
has the same limit and field order. The first line is `sumi system manifest 2`.
After `ro_compat` a sixth line `data 00000001` declares the supported
account and service layouts. The final newline remains mandatory.
[Trial admission](2026-12-21-sumi-kura-stage7-design.md#trial-and-rewind)
requires this declaration and validates the stored data. A system with
version 1 can remain the default. It cannot be selected as a new trial.
No change to the pool format or installation record is required.

**Historical encoding at 6L-3b.** The following description and gaps
record Stage 6 before the amendment.
The file is at most 128 bytes of UTF-8 text, five lines, each ended by one
`\n`, in this order and with nothing else:

```
sumi system manifest 1
arch x86_64
format 00010006
incompat 0000000000000003
ro_compat 00000000000000fe
```

(the values are an example). `arch` is `x86_64` or `aarch64`; `format` is
the pool format revision the system's engine reads, 8 lowercase hex
digits; `incompat` and `ro_compat` are the pool feature bits that engine
reads, 16 lowercase hex digits each. A manifest decodes only when its
bytes are exactly the canonical encoding of what it says
(`SystemManifest::decode`): another header (a later manifest version
included), a missing, repeated, reordered or extra line, upper case, short
or long digits, a missing final newline or more than 128 bytes is not a
manifest. `SystemManifest::for_arch(arch)` is what a build of this engine
writes.

A system is compatible (`Pool::compatibility`) only when its manifest is
read and decodes and: its `arch` is the one the running engine was
compiled for; its `format` equals the engine's `FORMAT_VERSION` and the
pool label's; it declares no incompat or ro_compat bit the engine does not
know; and it reads every incompat bit the pool requires and every
ro_compat bit the pool carries now. No manifest, an unreadable one (an
error below the lookup or the read: damage, answered `DAMAGED` online) or
a malformed one is refused, never assumed compatible; a system sealed before 6L-3b has none. The default
system is never checked: it is the system that was made or kept (this, and
the exact-match reading above, are among the choices the owner has not yet
seen: the stage 6 plan, "Rulings the owner has not yet seen (6L-3b)",
rulings 2 to 4).

Not covered: account and service schemas and irreversible migrations
(the recovery spec's "Trial system" item names them; nothing records
their versions yet), and the boot module beyond its storage engine (the
kernel and its ABI against the trial's userland: plan, 6L-3b unseen
ruling 6). The host writes the manifest: `cargo xtask` adds
`etc/system` with `SystemManifest::for_arch(guest arch).encode()`, mode
0644, to every build's `sys` file list, x86 and ARM
(xtask/src/image.rs, `system_manifest` in `sys_files_for`), so
`make_image`, `refresh_sys`, `sync_sys` and `stage_system` write it. A
disk made before 6L-3b gets it in `sys` at its next refresh; a system
sealed and staged before then has none and stays refused as a trial. Not
yet run in a guest.

## Repair, quarantine and relocation

1. Fence against purge, conversion and conflicting publication. Establish
   complete retained ownership including old maps, blind slots, uncertain
   bitmap holds and detached work. An unreadable root or inconsistent
   holder list cannot authorize repair, wipe, reuse or free.
2. On confirmed localized damage, read an independent source and verify
   the exact expected bytes against the trusted parent. Recheck identity
   under serialization. K1 allows overwriting only the bad copy with
   exactly those bytes. Flush and independently reread before recording
   success. A shared physical address provides no independent fallback.
3. On repeated failure, durably exclude the affected device range before
   resuming allocation. Preserve all references. Distinguish hardware
   quarantine from Stage 5 pending wipe. A failed service wipe remains
   outstanding even if the device range is permanently retired.
4. Evacuate live content by copy-on-write to **fresh logical addresses**
   backed by unaffected physical runs. Do not change a stripe in place
   in a newer map while an older root reaches the old mapping. The
   [ownership walk](../../../crates/sumi-kurafs/src/check.rs) requires the
   maps to agree at every reachable shared address. Preserve its changed
   second-stripe rejection test. Exclude the affected chunk from new
   allocations, including free holes within it. Reserve before copying,
   verify each source and destination, flush, then publish the replacement
   pointers and holder accounting in one ordinary commit per bounded batch.
   Revalidate under serialization. Leave pinned snapshots and old roots
   intact. If shared holders, bootstrap paths or a damaged ancestor cannot
   be rewritten safely, report incomplete evacuation and keep their holds.
   A whole-stripe remap would need a separate proof for every reader,
   checker, purge and rewind path before it could be considered.
5. Old roots continue to resolve their own maps. Preserve the old stripe
   and every associated hold until all references expire safely. Report
   residual degraded history. A quarantined range remains excluded even
   after its last reference disappears. Never report a purge complete
   if a required physical copy could not be overwritten and flushed.

The exclusion list must survive selection of an earlier root. Proposed
implementation uses a separate paired device ledger outside rewindable
trees, with reserved geometry, generation, checksum, pool and device
identity, and bounded capacity. Both copies must agree before writable
open. Persist additions to both and flush before resuming allocation.
On disagreement, exhaustion or loss, stop mutation and preserve the
source. Specify recovery for interrupted ledger publication and prove
non-overlap with labels, rings and both maintenance fences before fixing
offsets. Never clear a quarantine by aging out history.

Treat device exclusions as an overlay on **every** allocator, including
old-root reopen, bitmap reconstruction, scratch manifests and recovery
reserves. Subtract the union of excluded and already allocated ranges
once. Historical free counts may predate the overlay. Report raw and
usable free capacity separately. Before allowing writes on a rewound
view, reconstruct these holds even for excluded addresses its map calls
free. On a ledger fault prohibit writable admission and destructive replay.
Do not start a ledger change during active purge or a purge while ledger
publication is unresolved. A newly discovered failure that prevents a
required wipe keeps maintenance stopped.

Admission must be decidable without trusting a root selected for writing.
Specify where device identity is obtained before using it to validate
the ledger. If it comes from a selected root, keep selection provisional
and read-only until identity agrees. Preserve both guard checks first.

### Revision 6 fixture retirement after a failed repair

A failed write, failed flush or lost device stops the session immediately.
No retirement writes follow an uncertain write or flush. After an
acknowledged flush, a failed direct readback triggers one more read of
that same complete replica under the same ownership proof. Two failed
readbacks confirm recurrence for that physical range. A successful retry
does not authorize retirement or turn the original result into success.
In all of these cases stop the writer and require fresh admission.

Persist the full checksummed unit, with the prior ledger generation as
the incident identifier, two observations and the final failure reason.
Recheck both maintenance guards, the device identity and the exact prior
ledger pair. Validate the complete new pair before writing. Write, flush
and read back the low page, then the high page. Verify the pair again.
Any interruption requires admission from disk. An intact old pair keeps
its prior exclusions, an intact new pair applies the new exclusion and
any disagreement stops mutation. The last available record or generation
can persist a hold but cannot authorize further allocation.

## Evidence required before integration

Use golden previous/new images, unsupported and mixed declarations,
stripe aliasing and wrong-profile fixtures. Compare physical usage to
the independent oracle under sparse writes, sharing, downgrade, quota
refusal, conversion and purge. Inject lost acknowledgements and cuts
around reservation, each ledger write, destination flush, map publication
and release, then cut again during recovery. Rewind across a quarantine
and verify no allocation intersects it. Check stopped images on both
architectures. Long campaigns remain on hold until explicitly authorized.
