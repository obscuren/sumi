# Kura Stage 5 K · Purge recovery review

**16 December 2026 · implemented bounds and restart procedure**

The earlier design below records the rationale and experiment. The
implementation in `purge/{rebuild,barrier}.rs` makes these choices.

* Admit only a canonical partition up to 512 MiB, matching labels and
  identical twins for every slot. Check the entire history. Limit the
  path walk to this incarnation of the target volume. Unrelated clone
  staging predating it cannot hold its data. Pending addresses enter the
  selection only through a still-reachable pointer. Refuse uncertain
  mappings. An unclassified free address is never authority to wipe.
* Rewrite on a private overlay. Compare the rebuilt key sets, reconstruct
  retention and exact cut memberships, then check available scratch,
  generation, volume limit and all old and new allocations. The approved
  operation, notices and rewrite traces are in the candidate itself.
  Path trace uses a digest to avoid retaining an erased name in plaintext.
* Store two identical contiguous manifests in free space. Each has one
  header, one final slot, 74 prior slots and sorted 64-bit physical
  addresses for at most 65,536 wipe targets. Bind the pool, actor, nonce,
  arguments and generation. Flush and compare both copies before the first
  maintenance sector. Never take wipe offsets from the command.
* Each guard changes in one sector and includes both locations, page
  count, digest and generation. Ordinary opens stop on either guard.
  A lone guard with the old ring can complete activation. A lone guard
  with the final ring must verify zeroes before clearing. Both guards
  permit forward replay across mixed slots only if each sector matches
  that exact prior or final position. Missing, malformed or mismatched
  evidence stops recovery. A private reopen proves the candidate's
  receipt, data, checksums and allocation exclusion again on restart.
* Publish both new slots, flush, retire every other slot, flush and
  reread the entire ring. Wipe and verify the whole bounded set. There
  is no persistent per-batch cursor. A retry can repeat the entire wipe
  while reuse is fenced. Clear and verify one guard at a time. No path
  consults stale manifest pages after both guards clear.
* `kurafsd` and the locked persistent boot owner can resume. Normal
  open, rewind, image refresh and the offline checker cannot. Failures
  from activation onward invalidate the in-memory writer until reopen.

### Original design and test hypotheses

Based on `3749a01a`. All offsets are partition-relative.

## Promise and authority

Remove the exact relative path, including every replacement and
descendant, from live and saved views. Zero every exclusive physical
copy still identifiable in recoverable views, including inline metadata.
Shared survivors keep their bytes. There is no promise about previously
reused sectors, snapshots outside Kura, independently copied data, RAM
or device remapping. The box and eventual help must say so. No success
until the last durable clear. A failed operation may require offline
intervention.

Acquire sole ownership of a quiescent disk. Stop new readers and changes,
drain outstanding writes and pins, and disallow simultaneous host refresh.
Require an explicit, one-use `kura.purge` approval for loss of the
**whole pool's** recovery window, even for the owner and with `-f`.
Bind the observed pool, both rings, all point identities, path, actor,
operation ID and exact selection. Bind separate authority over foreign
owners and descendants. Refuse a protected set, service or sealed volume,
hidden or ambiguous selection, holds, outstanding work or unknown
ownership. A raw filesystem inventory is private to the trusted service.
Never return historical names to an unauthorised caller.

## Admission and staging

1. Read both labels, both clear records and all 148 slots directly.
   Require canonical, identical twins at each position, canonical empty
   slots or checked entries, correct recent position and consistent
   repeats of a commit. Reject a blind or stale twin even if ordinary
   recovery would accept its peer. Verify every kept commit read-only.
2. Walk physical addresses under **each root's own mapping**. Include
   data and both stripes of metadata. Identify entries independently
   in each view by path. Ancestor replacement changes identity. Subtract
   the union of complete post-edit survivor extents across live and saved
   views, including clones. Account for inline values by their leaf.
   Repack every shared affected leaf into a fresh zero-filled block.
   A missing path in the latest view says nothing about older roots.
3. Prove pending ranges against their originating roots. An unclassified
   range confers no authority to zero. If provenance is insufficient to
   exclude missing target data, refuse. Compare all unaffected objects,
   metadata and bytes, the bitmap and every index with a separate walk.
   Require exact cut intervals, e.g. {12,18} excluding 15, fresh GUIDs
   and preserved labels and UTC times. Publish trace, notices, receipt
   and counter changes in the candidate. A receipt becomes externally
   visible only after clearing the barrier.
4. Stage only in blocks free in the old allocation map and unreachable
   through **all** old roots. Preserve the old pool through this phase.
   Precompute the exact space for both copies of every new node, maps,
   data, trace, receipt and two immutable manifests. Reject insufficient
   space or a bound exceeded before activation. Flush, reopen privately,
   verify both copies and compare the old fingerprint again. Staging
   interrupted here leaves the old map authoritative.

## Interlock and sequence

For N blocks the labels are 0 and N−1. A is 1…74 and B is N−75…N−2.
Each has 64 recent and 10 timed positions. Maintenance records are
75 and N−76. Each 4096-byte record is sealed over its first 4064 bytes
and identifies the pool and its **own** block. Normal clear is the
existing exact canonical byte string. Never treat bad magic as clear.

The first experiment changed the generation near the start of the record
and the seal in the last sector. A cut could persist just one, leaving an
unknowable phase. For the sector-cut model, keep the first 3584 bytes
identical to canonical clear. Put generation at 3584, the 32-byte
manifest digest at 3592 and the seal at 4064. Issue a single final-sector
write per transition. Confirm the full 4096 bytes on readback. A device
with a torn **individual** sector still requires offline intervention.
While both active records and manifests verify, a partially replaced slot
may be completed only if each of its eight sectors matches the old or
final bytes at that exact position. Never accept arbitrary invalid slots.

Use the strictly increasing candidate commit as the operation generation,
strictly greater than every old slot. Reject exhaustion. Bind the old
ring digest, candidate slot digest, operation nonce, manifest locations,
length and digest into each immutable active record. Require equality
apart from address and seal. Manifest contains both complete ring images,
the final slot, verified sorted exclusive physical ranges and binding to
the new generation. It is disjoint from work, old and new allocations.
Use two copies and require byte equality. Do not retain mutable per-range
progress. Restart zeroing from the beginning with the quarantine held.
A full replay doubles work on one further interruption but never authorises
a wider range or allocates another cursor.

| Durable observation | Permitted action on re-entry |
|---|---|
| Two clear records | Normal selection only. No maintenance writes, even if a manifest happens to survive. |
| Invalid, unreadable, wrong generation, contradictory twins, foreign address or unknown slot | Refuse progress, including attempted repair, until separately verified offline. |
| One active and one clear, complete old ring | No publication yet. Revalidate entire staging and approval before finishing activation, otherwise remain blocked. |
| Both active, every sector matches its old or final image | Revalidate manifests and candidate, replace remaining old positions, flush and read back every copy. A torn position without proof of origin stops progress. |
| Both active, exact final ring | No selectable old or work root. Revalidate exclusive set and new ownership before every replay. Zero only quarantine, flush and read back. Repeat the whole set after any failure. |
| One active and one clear, exact final ring | Revalidate all final slots, audit, manifests and zero ranges. Only complete clearing after the checks pass. No wipe through a single active record. |
| Two clear, verified new generation | Query the durable receipt by nonce. A retry never resolves a possibly replaced pathname. |

Both active records must be flushed and read back before the first slot
change. The final ring contains just the new recent twin at generation
modulo 64. Write both final slots and flush before retiring all others.
Read back all 148 slots after the last flush. Normal allocation is
impossible throughout. There is **no** work root to replay. All freed
space including the immutable manifests remains inaccessible to the
allocator until the second clear is flushed and verified. A stale record
after reuse cannot match the exact final ring on any later commit.
Never use a guard from a previous operation without repeating admission.
Interrupted clearing is fail-closed. A device that can resurrect a
complete previously flushed disk state is outside the Disk contract.

## Sector-cut qualification

The single-unlink experiment now requires convergence after both the
original interruption and a further failed recovery. For each changed
position it checks all 256 old/new sector subsets, then injects a byte
outside both versions. All eight purge tests pass in release mode.
The experiment still takes its trusted manifest from the harness. It
provides no authority to activate a production fence.

## Bounds and review findings

The ring census costs 152 block reads, independent of capacity. Budget
two complete 148-block ring images plus a header and range pages per
manifest copy, and two independent fences. With 16 bytes per range,
4096 ranges and 4064 usable bytes per page this is at most 332 metadata
blocks for the manifests. Store a canonical final slot and implicit empty
positions to reduce this cost. Use bounded batches, at most 32 blocks
per I/O. For W exclusive blocks the wipe requires W block writes and W
verification reads per uninterrupted pass, plus 148 slot checks. A
device refusing flush has no finite completion bound. Bound planning
by pool size and counts and report explicit refusal. Hold no ordinary
service event loop in a synchronous maintenance walk.

All existing pool open paths converge at `Pool::open_inner`. Both
`open` and `open_at` reject either noncanonical fence before reading
the ring, including read-only modes. The host `open_pool` wraps the GPT
partition and uses `Pool::open` for check, image reuse and `sync_sys`.
The guest opens the same pool library. Fresh formatting is destructive
by definition and is never a fallback for an unreadable recognised
partition. Future rescue must preserve this ordering.

Two gaps need particular scrutiny. A successful ordinary `check` can
coexist with a missing twin. It cannot grant maintenance admission.
Also, a new metadata pointer written at the new commit cannot simply
be substituted into an older saved view under current birth rules.
Prove the exceptional memberships before exposing the destructive path.
