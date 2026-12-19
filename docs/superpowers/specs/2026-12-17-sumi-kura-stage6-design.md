# KuraFS Stage 6 · Integrity and recovery

17 December 2026 · Phase 10 · Design decisions Q1–Q34

This is the implementation contract for the development filesystem. The owner
settled the numbered choices. Mechanisms and example commands below are
engineering proposals where those choices leave room. No Stage 6 result is
claimed here. The baseline is `c6c61824`, including the
[filesystem review](../plans/2026-12-16-sumi-kurafs-review-plan.md#r6-verification-and-stage-6-handoff).

| Read alongside | Responsibility |
| --- | --- |
| [Disk format](2026-12-17-sumi-kura-stage6-format.md) | Representation, allocation, compatibility and durable transitions |
| [Recovery](2026-12-17-sumi-kura-stage6-recovery.md) | Startup, authority, failure handling and recovery actions |
| [Implementation plan](../plans/2026-12-17-sumi-kura-stage6-plan.md) | Dependencies, work boundaries and regression checks |
| [Qualification matrix](../plans/2026-12-17-sumi-kura-stage6-qualification.md) | Evidence needed to close Phase 10 |

## Scope and precedence

Keep [K1–K11](../../invariants.md#16-kura-phase-10), the
[original design](2026-12-11-sumi-phase10-kurafs-design.md), the
[Stage 5 layout](2026-12-15-sumi-kura-stage5-layout.md) and the
[purge protocol](2026-12-15-sumi-kura-purge-recovery.md). This stage
supersedes immediate repair on read, the single-copy-only data policy and
the shell-only recovery experience. It adds recovery-only access to a
second disk. Keep the console and storage service usable without the desktop.

General second pools, device adoption, send, mirrors across devices, the
update service and serial rescue stay in Phase 10b. Defer encryption,
the graphical installer and Files integration. Reinstallation from trusted
media and initial console provisioning are in scope. A checksum establishes
agreement with an expected value. It cannot authenticate installation media.

## Q1, Q19–Q23, Q26, Q34 · Protection and capacity

Keep two metadata copies. Use a volume policy of `copies=1` or `copies=2`
for newly allocated file data. Inline payload inherits the tree's protection.
Default `service/accountd` and persistent `service/NAME` state to two.
Homes, sealed system content, ordinary volumes and disposable data default
to one. Explicitly classify service storage at provisioning. A shared
`var` directory is insufficient evidence of service ownership. Copies on
one device improve recovery from local damage. Device loss still needs
an independent backup.

| Operation | Guarantee |
| --- | --- |
| Allocate | Reserve all required stripes and transition costs before mutation. Refuse insufficient capacity without silently reducing protection. |
| Account | Show logical size, physical charge, protection overhead and available space separately. Preserve Stage 5 sharing, automatic exemptions, manual history, pending holds and settlement. |
| Change policy | Require administrative authority. Show existing coverage separately from policy. Rewriting an extent uses the new policy. |
| Convert | Explicit resumable job in either direction. Report progress, remaining cost and pinned historical copies. Do not silently rewrite snapshots or discard their sole good copy. |
| Quarantine | Persist suspect regions outside allocatable space. Revalidate every reference before relocation. Keep an unresolved finding when relocation is unsafe. |
| Reserve | Carve out bounded recovery capacity separately from the freeing margin, delegated reserve and volume guarantees. Only validated recovery work can spend it. |

Size the reserve from measured transition costs before enabling recovery writes.
Refuse work that cannot fit. Never borrow the freeing margin to finish a job.
Use fresh disposable pools for this incompatible revision. Until v2,
incompatible changes remain permitted. No v1 freeze or release-candidate
promise. Never silently convert or erase an existing disk.

## Q2–Q4 · From a failed read to a verified repair

1. Verify the requested unit against the trusted parent before exposing bytes.
   Try its independent twin on failure. Return verified bytes immediately when
   available. Record the failed replica separately. With no verified source,
   return `IO` for the affected range and preserve access to independent ranges.
2. Enqueue a bounded finding keyed by pool, retained root, volume incarnation,
   object, data generation, logical range, birth, expected checksum and bad
   replica as applicable. Preserve structural identities even without a path.
   Coalesce repeats. On overflow mark coverage incomplete and schedule rescan.
3. For file recovery, search permitted retained versions for independent bytes
   matching **the entire damaged verification unit** against its expected
   checksum. A shared pointer offers no second source. A name match, matching
   length or a valid checksum for different bytes cannot authorize repair.
   Offer differing content through explicit restore with fresh authority.
4. Serialize with publication. Recheck both maintenance guards, root selection,
   old maps, complete retained ownership, source bytes, destination identity,
   current damage and exclusive access to the write. Never use a diagnostic
   record as write authority. Drop stale requests and re-evaluate changed
   mappings. Unreadable roots, inconsistent owners and uncertain writes
   prevent mutation. Retain blind slots and uncertain bitmap holds.
5. For K1 in-place repair, write only the bad copy with exactly the bytes
   named by its parent. Flush and independently reread from storage. Preserve
   the source. Report success only after verification. Reopen and re-evaluate
   after uncertain completion. Never publish speculative success.
6. On failed verification stop repeated in-place writes. Prioritize a local
   check, expand to a full scrub if further damage appears, quarantine
   recurring faults and attempt safe relocation. Multiple regions warrant a
   persistent device warning. Safety takes priority over completing a repair.

A 128 KiB extent with one expected digest has 128 KiB verification granularity.
Do not claim to know which 4 KiB page failed. Holes have defined zero contents.
A verified cache hit cannot prove a second physical copy was read. Retain
generation-specific executable handles and invalidate stale integrity evidence
on content changes. A repair that restores identical bytes leaves user content
and its modification time unchanged.

| Q3 pool state | Permitted operation |
| --- | --- |
| Healthy | Normal service with no known outstanding fault. Show coverage and last scrub separately. |
| Degraded | Localized faults. Continue safe independent service, report affected ranges and pending work. |
| Read-only | A trustworthy view exists but mutation is unsafe. Expose only validated content. |
| Stopped | No safe view or maintenance forbids selection. No ordinary open, browse, repair, rewind or allocation. |
| Unavailable | No usable device. Bound requests and preserve uncertainty across reconnect. |

Re-evaluate after each transition. Clear a finding only with matching evidence.
A restart, trimmed log or missing record cannot improve health. When a
failure cannot be persisted, surface incomplete evidence on reopen. A
previous clean record proves only the cut and time it names. Reopen through
the ordinary guard checks before restoring write access. Loss of required
system or account state can require recovery even with a readable pool.

## Q6–Q8, Q24 · Online maintenance

| Surface | Contract |
| --- | --- |
| `kura status [PATH]` | Read recorded evidence with scope, age, coverage, active work and uncertainty. No implicit scan. |
| `kura check` | Strictly read-only diagnosis. No repair, log append, checkpoint, allocation or timestamp write to the source. Owner ruling (2026-12-19): a completed check with findings turns the pool Degraded; the scan stays write-free, and the service's next ordinary commit records the known fault. |
| `kura scrub` | Administrator starts online verification with safe deferred repairs. Support progress, pause, resume and cancel. |
| `kura set copies=2 VOLUME` and `kura protect VOLUME` | Proposed separate policy change and conversion interfaces. Preview cost and confirm a reduction. |

The existing [checker](../../../crates/sumi-kurafs/src/check.rs) can repair
during writable checks. Split observation from mutation. The existing read paths in
[store.rs](../../../crates/sumi-kurafs/src/store.rs) can repair on a normal
read and on a full-copy check. Disable both paths before admitting Stage 6
writes, including during mount and host refresh. Read-only diagnosis must
also suppress bitmap rewrites, repair events and deferred write requests.
An observation must distinguish a bad twin from a completed repair. Supply a write-denying
disk adapter for offline inspection. Online diagnostic requests cannot
enqueue writes as a side effect. Compare independent physical read counts
with logical units verified.

Scrub every reachable data and metadata copy, old mappings, retained slots,
history, snapshots, staged and detached work, allocation and pending state.
Recompute allocation independently and reconcile ownership. Exclude unused
payload. Do not certify a tree whose descendants were inaccessible. Separate
**scan completed** from **all findings resolved**. A completed scan with
unresolved damage must show the finding and last attempt separately.
Throttle retries after error or cancellation, even when fourteen days
overdue. Keep manual scrub available. An unresolved fault must neither
reset the success clock nor start a tight loop.

Use a cooperative scheduler in `kurafsd`. Service critical safety work
first, then queued repairs, ordinary requests, scrub and conversion, then
optional housekeeping. Bound bytes, requests, elapsed work and memory per
turn. Guarantee foreground opportunities under repair load and maintenance
progress under sustained foreground work. Yield outside publication. Pause
at safe boundaries for purge, shutdown and cancellation. Do not hold an
unbounded list of paths or pin all history indefinitely.

Schedule seven days after the last successful scrub. Prefer idle windows.
At fourteen days make low-priority progress even on a busy machine. Use
monotonic timing for dispatch and validated wall time for persisted age.
For missing evidence, schedule initial verification. For invalid or regressed
time, advertise unknown age and allow manual and paced background work.
Coalesce overdue requests. Failed scans cannot reset the success clock.

Bind progress to a validated coverage set. Persist completed work only after
verification. Revalidate identities and revisit changed or newly allocated
units before certifying them. Fix the pass boundary at a specific durable
cut. For each checkpoint either keep the requisite roots safely pinned
within a measured bound or invalidate coverage lost to root retirement.
Do not let pins obstruct a required release indefinitely. After interruption
use current reachability to retain only proven coverage. Track newer writes
as a separate backlog so continuous writers cannot prevent a pass ending.
If the change log overflows, invalidate affected coverage and rescan. If coverage cannot be reconciled, restart the
affected portion conservatively. Report the generation covered and pending
changes separately. Exclude self-generated progress churn from the completion
criterion while checking its records on read. Restart and cancellation leave
incomplete evidence visibly incomplete.

Owner rulings (2026-12-18) for the maintenance service. Service storage
stays out: `kura set copies`, `kura protect` and the protection preview
refuse every volume that is not ordinary file storage (service volumes by
kind or name, and the sealed system image). Pool state is public but
redacted: any user reads the Q3 state word and whether writes are refused,
with no paths and no counts; administrators read the details through the
approved `kura status`, where coverage, last-scrub age and lost integrity
evidence are separate fields and never a state of their own. `kura check`
needs the CLI attached: each poll extends it, and an abandoned check expires
and releases its pin. On a read-only mount it holds no pin at all, so a
diagnosis runs exactly when writes are unsafe.

Owner rulings (2026-12-19). Immediate alerts, as ZFS's zed delivers them:
pool and device events (the pool turning Degraded or Stopped (failed), the
read-only warning, unrecoverable damage) alert at once, at most once per
event class per pool per hour (source and wire built in 6I-11a, audiences
and `kurafsd`'s routing in 6I-11b, the clients in 6I-11c; guest evidence
owed on qualification row I07); owner
file notices stay, and delivery at login or shell start stays as the
catch-up. Audiences ("Admins only"): Damage alerts go only to
administrator sessions (those `privd`'s `kura.maintenance` rule matches on
the stamp, never uid 0 as such); Degraded, read-only and Stopped alerts go
to every logged-in session, redacted like the public state. Each audience
has its own instance and sequence, so no session sees a gap where a hidden
alert was. A read-only
mount keeps its health findings in memory (Q10; built in 6I-10). A
completed `kura check`
with findings turns the pool Degraded (built in 6I-9: the scan writes
nothing; a writable mount records the known fault at its next ordinary
commit, a read-only one keeps it in memory). Scrub as ZFS does: only a
clean scrub clears the known-fault mark, never a verified repair (the
behaviour since 6I-5). Configurable notification actions, like zed's
zedlets, will come later; the health event source must stay hook-ready so
they need no wire change.

## Q9–Q10 · Integrity evidence and privacy

Expose `INTEGRITY` through the file service on a currently authorized
handle. Bind responses and bounded detail pages to the same incarnation,
generation and evidence revision. Restart pagination on change. Recheck
authority on follow-up actions. Include time validity, coverage, expected
protection, known failures, repair outcome and permitted restore candidates.

Owner ruling (2026-12-18): a "currently authorized handle" means the file's
owner, holding read on it now, through the readable handle they opened. File
integrity evidence is owner-only: group read access or administrator rights
grant none of it, restore candidates included, so other readers never learn
snapshot names. Service storage stays out (K9). A whole-pool rewind drops
findings saved after the chosen root. A continuation whose binding no longer
matches (generation, owner, length, policy or evidence revision) answers a
distinct restart status, checked after authority, and never mixes pages.
Completed verifications are dated only with validated wall time that never
runs backward; otherwise the reply says the clock was invalid.

| File result | Minimum evidence |
| --- | --- |
| Unknown | Evidence unavailable, inconsistent or stale |
| Never verified | Known generation with no completed verification |
| Partially verified | Verified subset of current contents |
| Verified | All content of this generation verified with no outstanding content failure |
| Damaged | Known unresolved unreadable range, even if other bytes verify |
| Repaired and verified | Repair reread succeeded and full current content is verified |

Report replica health separately. A file can be readable with reduced
redundancy. Coalesce ordinary successful reads. Keep bounded per-file
summaries and durable unresolved range evidence separately from the
diagnostic ring. If detail capacity runs out, retain an incomplete marker
and require rechecking. Never infer clean from eviction. Avoid writes on
every read and per-block timestamp tables.

Reuse the Stage 5 private event sequence, 10,000-record ring, separate
notice queue and acknowledgement protocol. Preserve time validity, owner
isolation, coalescing, dropped counts and retry. Never place raw private
paths or contents in public diagnostics. Resolve paths under current rights.
Keep health reporting possible in memory when persistent writes are unsafe.

Owner ruling (2026-12-19 (b)), built in 6I-10: a read-only mount keeps its
health findings in memory. The service that mounted the pool read-only opts
in once; no view, trial, fork or reader of the pool ever does, and a status
page records nothing. Reads then record bad copies, damaged units, dated
coverage and faults no file carries, as a writable mount does, but nothing
is queued and nothing is written. The findings serve the owner (Q9) and
the administrator's report, which says they are kept in memory only and
lost at unmount; a later writable mount can look healthier until a read or
scrub finds the damage again, an accepted limit of Q3.

| Event | Audience |
| --- | --- |
| Successful scheduled scrub or corrected metadata | Private history and status |
| Repaired user contents | Owner notice and administrative history |
| Unrecoverable file | Immediate private owner notice and administrative alert |
| Repeated corruption | Persistent administrative warning |
| Read-only transition | System-wide warning without private details |
| Unsafe startup | Recovery console |

Deliver pending notices after authenticated login. An administrator may see
pool findings without inheriting access to private files or service storage.
Preserve F1 and K9 in normal operation. No new raw disk handle for the CLI.

## Q5, Q11–Q18, Q25 · Recovery

Hold Shift at startup for a local text menu and advanced shell. Boot the
same independent set automatically when the installed system cannot safely
start. The [recovery contract](2026-12-17-sumi-kura-stage6-recovery.md)
covers temporary system selection, explicit whole-pool rewind, KuraFS and
FAT32 export, partial files, trusted-media reinstall, erase and install,
target confirmation and first administrator provisioning. Retire the ESP
credential copy. Never synthesize missing accounts on an existing pool.

## Q27–Q34 · Completion

Require both architectures, cross-architecture exchange, measured budgets,
1 TiB geometry, fault injection, real console journeys, independent evidence
and severity triage per the [matrix](../plans/2026-12-17-sumi-kura-stage6-qualification.md).
**All long tests are on hold until the owner explicitly authorizes them.**
A held required test remains outstanding. The 24-hour endurance run is
required for final qualification and the 72-hour extension is optional.
Physical-device claims need separate hardware evidence.
