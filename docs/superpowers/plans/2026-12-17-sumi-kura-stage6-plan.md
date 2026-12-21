# KuraFS Stage 6 · Implementation plan

17 December 2026 · Phase 10 · Planned against `c6c61824`

Read the [design](../specs/2026-12-17-sumi-kura-stage6-design.md),
[format contract](../specs/2026-12-17-sumi-kura-stage6-format.md),
[recovery contract](../specs/2026-12-17-sumi-kura-stage6-recovery.md)
and [qualification matrix](2026-12-17-sumi-kura-stage6-qualification.md)
together. I, R and C identifiers below name matrix rows. 6A–6G are committed
(see the branch log) but their boxes were never ticked; boxes are kept from 6H on.
The [R6 handoff](2026-12-16-sumi-kurafs-review-plan.md#r6-verification-and-stage-6-handoff)
is the regression floor.

**Owner hold.** Do not launch long tests, including broad performance runs,
extended fault campaigns, full guest suites or endurance runs, until explicitly
authorized. Build harnesses and use short focused fixtures independently.
Keep each outstanding result marked held. Never schedule an automatic run.

## Working order

Use A through N as the integration order. Each checkbox is a reviewable
increment, not permission to commit. First capture a failing fixture or a
measured baseline. Make the smallest change that satisfies it and verify
the result independently. Give shared protocol, dependency, runner and image
edits one owner at a time. Use isolated synthetic accounts and separate
disposable images per architecture and case. Protect `run/disk.img`, personal
pools and credentials. Preserve earlier test controls and evidence.

A precedes format changes. B and C provide isolated fixtures.
Keep writer activation separate from the format bump. B–E use disposable
test-only writers until strict duplication, ownership and deferred repair
are in place. F must enforce ledger exclusion before enabling general
writes. Existing development pools stay on the old writer or refuse
incompatible media. Do not mix the two writers on one pool. D is the
authority boundary for E and F. G can use C and D without relocation.
Build a bounded dispatch primitive in E for F and G, then integrate them
in H. Design the event and client contracts in D before exposing them in I.
J can prototype against read-only fixtures after D. K and L require J.
M integrates J–L with provisioning. N needs all earlier evidence.

For each step run the smallest matching crate and test filter in the
[matrix runner inventory](2026-12-17-sumi-kura-stage6-qualification.md#runner-inventory).
Use `sumi-kurafs` for engine cases, `sumi-kurafs-serve` and `sumi-proto`
for policy and wire cases, the user-std manifest for guest service and
command host tests, and `xtask` for image and runner fixtures. Add exact
test names to the evidence as they land. Run affected short guest checks
where available. Separate development evidence from full qualification.

## 6A · Baseline and independent oracles · C03, C04, C06

- [ ] Pin the unmodified baseline, compiler, emulator, firmware, disk
  geometry and workload recipes. Record small baseline samples before
  changing the engine. Preserve the baseline revision for held measurements.
- [ ] Extend `crates/sumi-kurafs/src/tests/pool.rs` and `sim.rs` with
  physical stripe reads, attempted writes, dropped flushes, replacement
  devices and second cuts. Make an intentionally lost acknowledgement
  fail the independent client model. Keep the existing negative control.
- [ ] Define matched read, write, namespace, mount and foreground latency
  benchmarks. Instrument bytes read on open, peak memory and maintenance
  queue depth. Freeze budgets only after paired baseline evidence exists.

Exit with a reproducible fixture recipe and a demonstrated failing control.
Do not gate short development work on unauthorized campaigns.

## 6B · Format and admission · I01, I04

- [ ] Add old, new, mixed, malformed and unsupported golden fixtures in
  `format`, `volume.rs`, `ring.rs` and `purge`. Trace zero writes on refusal.
- [ ] Pin version and bit assignments, field offsets, bounds and record
  identifiers. Resolve paired quarantine ledger placement and interrupted
  update handling before fixing geometry. Check all arithmetic at limits.
- [ ] Update formatting, opening, offline diagnostics and xtask image probes
  together. Test both maintenance guards before any selection. Require
  explicit new-image creation. Keep ordinary new-format writers disabled
  until the activation checks after F.

Exit when every reader diagnoses unsupported media without fallback,
refresh or reformat, and fresh test fixtures round-trip.

## 6C · Duplication, quota and reserve · I01, I08

- [ ] Force a write where only one stripe fits. Extend `chunks.rs`,
  `alloc.rs`, `data.rs` and `store.rs` for disjoint DUP data. Preserve
  inline and sparse behavior and the 4 KiB and 128 KiB extent shapes.
- [ ] Update `quota.rs`, `space.rs`, `pool/projection.rs`, sharing,
  service release and purge. Reconcile physical costs independently for
  clones, snapshots, staged work and rollback. Verify every service copy.
- [ ] Measure and bound emergency capacity independently of the freeing
  margin and delegated reserve. Test fragmented and nearly full pools.
  Wire service defaults through host and guest volume creation.

Exit with atomic refusal, matching physical counts and a successful
freeing operation under pressure. No downgrade on insufficient space.

## 6D · Read-only evidence and health model · I03, I04, I06

- [ ] Give the walker each retained root's own validated bootstrap and
  map. Include data reachable only through older roots and their bitmap
  copies. Bound work across steps. Keep distinct physical replica reads
  even for logically shared bytes and preserve conflicting-map refusal.
- [ ] Reproduce a writable check repairing a bad twin. Split observation
  from repair in `check.rs` and `check/history.rs`. Trace no writes on
  diagnosis, including queued side effects and mount-time cleanup.
- [ ] Walk both stripes, every retained map, pending and detached holders.
  Reject inconsistent ownership, blind reuse and uncertain authority.
  Keep unreadable subtrees explicit. Compare against the physical oracle.
- [ ] Define generation-bound findings, private event fields, pool states
  and a read-only query interface. Distinguish missing history from success.

Exit with diagnostic fixtures for all five states and unchanged source
images, including stopped and maintenance-active cases.

## 6E · Deferred repair · I02, I03, C02

- [ ] Verify a read returns correct bytes before the first repair write.
  Add a bounded queue and cooperative step in `user-std/kurafsd/src`.
  Cover duplicate requests, queue pressure and service restart.
- [ ] Revalidate the destination, exact source checksum, current retained
  ownership and guards under publication serialization. Test stale work
  after overwrite, purge, rewind, object reuse and policy change.
- [ ] Inject cuts around repair, flush and reread. Verify independently.
  Reject aliases as fallback and require consent for different bytes.

Exit when a failed or uncertain repair never destroys the verified source
or reports a successful repair without proof.

## 6F · Quarantine and relocation · I09, C02

- [ ] Simulate persistent and transient faults. Test exclusion after reboot,
  earlier-root selection, ledger exhaustion and disagreement.
- [ ] Prove that a changed second stripe at a retained logical address
  still fails ownership validation. Test live evacuation to fresh logical
  addresses with shared, frozen and historical holders. Reconcile physical
  exclusions with old bitmaps and scratch allocations after rewind.
- [ ] Reserve a replacement, verify every required range, publish safely
  and retain old maps. Refuse uncertain relocation. Cut before and after
  each ledger and mapping transition, including recovery itself.
- [ ] Audit bootstrap, purge and service-retirement interactions. A retired
  region cannot satisfy an outstanding wipe. Preserve stopped sources.

Exit when no reopened allocator reuses excluded space and all historical
readers see their own mappings or explicit damage. Before activating the writer, exercise B–F together
on a disposable image, including restart on a damaged duplicate. Require
no inline repair, no allocation in an excluded region and zero attempted
writes on every denied admission. Keep host refresh off recovery sources, except the guarded `sys`-only refresh of an existing safe run disk (owner Q1): it never replays and never creates; an unsafe or full disk is attached as found, and a missing disk is not attached at all (with a hint to make one).

## 6G · Explicit protection conversion · I08, I10

- [ ] Add authorized policy changes and separate conversion preview,
  start, pause, resume and cancel. Show actual coverage, cost and holds.
- [ ] Convert bounded live batches with atomic progress. Exercise both
  directions, concurrent writes, cross-policy clones, policy reversal,
  snapshots and quota failure. Verify existing history independently.

Exit with truthful partial progress after interruption and no implicit
rewrite of retained versions.

## 6H · Scheduler and scrub · I05, I06, I11

- [x] Integrate E–G and scrub with the service dispatch loop. Cap work
  per turn and measure foreground fairness under sustained maintenance.
  (The fairness measurement is held for the 6N run on the test machine.)
- [x] Use a fake clock for seven-day idle preference, fourteen-day progress,
  invalid time, restart, missed periods and manual scrub. Exercise priority
  local checks and escalation after further damage.
- [x] Persist cut identity and conservative coverage. Revisit changed
  allocations and old maps. Test cancellation, concurrent deletion,
  checkpoint loss, shutdown and second interruption.

Exit when neither stale progress nor a partial pass can certify a changed
generation and background work eventually advances.

## 6I · Integrity protocol, status and notices · I07

- [ ] Add bounded, versioned requests in `crates/sumi-proto` and policy
  checks in `crates/sumi-kurafs-serve`. Test malformed messages, stale
  pagination, revoked access, cross-owner paths and service isolation.
- [ ] Implement `INTEGRITY`, status, check, scrub and protection controls
  in the service and boot-resident `user-std/tools/src/bin/kura.rs`.
  Verify status does not scan and check cannot repair.
- [ ] Integrate private events, immediate alerts, login delivery and retry
  with `privd` and `logind` where applicable. Force ring wrap, notice
  pressure, missing history and inability to persist diagnostics.

Exit with matching owner, stranger, admin and service observations across
restart. No raw private paths in public output.

Engine evidence so far (`sumi-kurafs`, invariant K-I1): 6I-1 wire
contracts in `sumi-proto`; 6I-2 `integrity::record::tests`,
`integrity::tests` and `tests::repair_worker::integrity` (including
`generation::`); 6I-3 `integrity::durable::tests`,
`integrity::checkpoint::tests` with `rulings::`, `loss::` and
`unsaved::`, `integrity::verify::tests`, `integrity::retire::tests` and
`tests::repair_worker::durable`.

6I-4 file `INTEGRITY` service (item 1 and 2, file side): `Pool::file_evidence`
(`integrity/evidence.rs`), `Fs::integrity` in `sumi-kurafs-serve`
(`tree/integrity.rs`) and `Conn::integrity` in `kurafsd` (`open/integrity.rs`),
routed in `conn.rs`. Owner ruling 2026-12-18: evidence is owner-only, restore
candidates included; group readers and administrators are refused. Service
storage is refused on every page; a stale continuation answers
`kura::integrity::RESTART`; reads date verifications with `kurafsd`'s
validated high-water clock (`maintenance/wall.rs`). Tests:
`tree::integrity::tests` with `durable::` (owner, stranger, group reader,
admin, service, pagination, stale binding, clock, restart, rewind) and
`kurafsd` `open::integrity::tests`, `maintenance::wall::tests`,
`open::tests::connection_cost_is_measured` (charged a full path).

6I-5 pool maintenance service (items 1 and 2, pool side): `Op::PoolStatus`,
`Check`, `Scrub`, `Copies`, `Protect` and `Protection` under privd action
`kura.maintenance` (admin, password, never remembered; both policy files),
and the public `Op::Health`. `sumi-kurafs-serve` `management/maintenance.rs`
(approval bound to request, stamp, mount, pool UUID, committed revision and
lifetime, never an implicit commit), `maintenance/report.rs` (the five Q3
states; coverage, last-scrub age and `integrity_incomplete` as separate
fields) and `maintenance/check.rs` (`Checks`, held by `kurafsd` outside `Fs`
because a scan is not `Send`). `scan.rs` scans a read-only mount without the
scrub pin. `kurafsd` routes polls from /home, passes its validated wall time
and arms its timer on `Checks::deadline`. Owner rulings 2026-12-18: service
storage stays out of copy and protection controls; pool state is public and
redacted; `kura check` needs the CLI attached and an abandoned check expires.
Review fixes: degraded also counts refused repairs
(`RepairStatus::refused`) and files with unresolved findings, live or saved
(`Pool::integrity_unresolved`, memory only), and a durable known-fault mark
at `(0, 38, 2)` (integrity/fault.rs) carries what no saved row does: a refused
repair, a metadata or snapshot-read fault observed since the mark was last
written, a repair request of any kind still pending when a rebind of the
queue drops it (an ordinary commit counts them all, so a dirty file's read
fault is in that commit's mark), a live finding no saved row holds at a commit, a fault the table
cannot hold, and a finding superseded, removed, or retired with its volume or
a purged object while kept roots may hold the damage. Lost evidence alone
never sets it. Ordinary commits and checkpoint publications set it when no
mark stands and never clear it. `Fs::close` and the background commit timer
commit for an unwritten mark, so an idle pool records a refusal too; the
timer first lets a runnable repair settle its request (at most one interval),
so its commit never drops a repair the worker was about to make (Q6). Only a
clean scrub of a cut at or after its commit retires it, so a verified repair
clears the queue and the live finding but not the mark. A clean scrub whose
epoch never changed discharges every live row's per-copy findings (never
coverage or markers), commits during the pass included (each finding was
observed on committed data before the pass pinned its cut), so a stale
finding from a transient fault clears without a restart, even on a busy
pool. The last commit before a clean stop counts every pending repair
request, so a conversion's observation survives the restart too. So neither a refused repair nor a restart turns a
known fault back into healthy (Q3, I07). Status shows "Unresolved fault
known" to admins (recorded, or learned since the last commit), and lost evidence stays a separate field. While any connection holds an unconsumed, unexpired
approval (a maintenance one until 6G-R; any approval since, since every one
binds the commit), `kurafsd` takes no scrub, repair, conversion, history or
health turn and no background-only commit (`Maintenance::hold`), so the
exact-commit binding survives the password box; consumption, the connection's
close or the 120 s expiry ends it, and the timer wakes at the expiry. Holds
share a budget of 120 s in any 240 s window; once spent, none holds again until
maintenance has been free 120 s and run a turn, which bounds the starvation a
hold can cause. Any client's writes or uncommitted changes can still break a
non-status approval (`BUSY`); on a `BUSY` after the box `kura` does not ask
again, it says the pool changed after the approval and to run the command
again (a volume removal says the volume may be in use instead), and before
any box it asks again, at most 40 times (6G-R). Pause and cancel compare the job's
identity, not its progress. The plain `consume` is test-only and refuses
maintenance. A check binds the cut its first step pins, so a commit before
that step costs no second approval, and an unstarted check holds nothing. A
first check poll turned away by the scrub pin keeps the session; only a
successful or kept poll attaches the session, and closing that connection
drops it.
Tests: `management::maintenance::tests` with `check::`, `degraded::` and
`controls::`, engine `tests::repair_worker::fault`, `kurafsd`
`maintenance::dispatch::tests::hold`, privd
`kura_maintenance_requests`, sumi-policy `parse_shipped_policy`.

6I-6 `kura` CLI (item 2, client side): `kura status PATH` (the owner's
evidence through `INTEGRITY`, buffered until every page matched; a stale
continuation restarts from scratch at most three times, 64 pages in all,
and mixed pages are never shown; the time is the service's validated one,
"time unknown" for `ClockInvalid`, and an age only from a local clock past
2000 and not behind it), `kura status` (public `Op::Health`: state word and
one plain line) and `kura status --details` (approved `PoolStatus`),
`kura check` (one approval, then polls with the token on the caller's /home
connection, 5 ms apart, at most about six hours; it advances only while the
command stays attached; a first turn the server turned away with `BUSY` is
polled again for about twenty seconds, then the check "could not start"; a
later `BUSY` ends it as interrupted). The server answers `BUSY` only for
what clears by itself: a moved revision, an uncommitted pool, or another
request in flight (privd's box, another check). Such a refusal comes before
privd shows a box, so the command binds the new revision and asks again,
250 ms apart, at most 40 times; a `BUSY` after the box is never retried and
says the pool changed after the approval. A refusal that waiting does not
clear is answered with its own status, asked once and named in a plain line:
`EXISTS` for a scrub or conversion that already runs or is already as asked,
for copies already at N, and for a conversion with nothing to convert;
`NOT_FOUND` for pausing, resuming or cancelling a job that is not there (or
a volume that is not); the new `DAMAGED` (-114) for a conversion start while
a live mapping has a quarantined copy (repair first). The changes are
`kura scrub [ACTION]`, `kura set copies=1|2 VOLUME` and
`kura protect VOLUME [preview|ACTION]`; VOLUME is `home/USER`, `data/NAME`
or a system volume as in `kura snap` (one shared rule, `named_volume`), and
any other bare NAME is `data/NAME` as in `kura volume limit`. The start hint
after a preview is printed only when it shows extents to convert, and the
PATH of `kura status PATH` is printed escaped. Files
`tools/src/bin/kura/integrity.rs`, `kura/maintenance.rs`, `kura/online.rs`
(guest transport), their tests, and `specs.rs` help rows; serve
`management/maintenance.rs` (`check_control`, `check_start`). Tests: `kura`
`integrity::tests`, `maintenance::tests`, `maintenance::end_tests`,
`maintenance_parse_tests`; serve
`controls::a_control_that_does_not_fit_the_job_is_refused_for_good`,
`controls::a_conversion_start_names_why_it_cannot_run`. Guide: `docs/kura.md`
"Pool health and maintenance".

6I-7 health events engine (item 3, engine side; invariant K-I3, format
"Revision 6 health events"): `Pool::record_health` adds reason codes 16 to
22 to the Stage 5 ring (item 29) and notice queue (item 30) with one
canonical shape that open enforces. The ring names no file; only file
repaired (18) and file damaged (19) notify, and a notice carries the file's
owner identity (volume ID, volume UUID, object, data generation), never a
path (owner ruling 2026-12-18), for the service to resolve at delivery.
Notices coalesce per owner, reason and file; ring entries per reason and
owner per UTC hour, or within 64 commits for an unknown clock. File notices
stop at 4,096 (half the 8,192-notice queue, so Stage 5 notices keep room)
and 64 per owner, and a dropped notice still writes the
admin entry. Each event or acknowledgement is one maintenance publication
(`publish_health`) that waits while repairs are pending, never touches the
repair queue, its epoch or the scrub record (K-M1), and carries the 6I-5
known-fault mark `(0, 38, 2)` and the unsaved filter `(0, 38, 1)` as an
ordinary commit would (`integrity/carry.rs`): set or grown, never retired or
shrunk, and without room for them the whole event fails `NoSpace`.
`LiveHealth` keeps the read-only warning in memory while writes are
impossible. Tests: `snapshot::timing::health::tests` with `pressure::`,
`refusals::` and `shape::`, and `tests::repair_worker::health`. The service
side (recording, delivery, login notices, read-only warning) is 6I-8.

6I-8 health service (item 3, service side; K-I3): `Health` in
`sumi-kurafs-serve` (`health.rs`) turns the scheduler's repair and scrub
outcomes (`Signal`, with `Pool::repair_subject` read before each repair
step) into events 16 to 22, saves integrity evidence through
`checkpoint_integrity`, records the read-only warning once writable
(`LiveHealth`, shown from memory meanwhile through `set_read_only_warning`
and the public `Health` state) and applies owed acknowledgements: one
commit per turn, 10 ms apart, backed off 1 s to 64 s on `Busy` or `NoSpace`,
owed in memory and retried after 1 s on `ReadOnly` or `Failed`; at most 64
owed events, an event beyond that counted in the ring's durable suppressed
diagnostics by the next health event's commit, and 64 dropped owner notices
(retried hourly, or when that owner acknowledges one). A file event is
reported once per mount for the same contents (volume, object, data
generation), within a 256-entry first-in, first-out memory, so a file can
be reported again after 256 others. A file the engine refuses (removed, another owner, service
storage, unreadable) is retired; a refused `FileDamaged` owes a health
alert instead, so the administrator still sees it. Every health commit is
dated by `kurafsd`'s validated `Wall` stamp; a Stage 5 acknowledgement keeps
the raw clock (`health::Dates`), so a zero stamp never moves the pool's
record forward; a read-only
transition keeps its first observation as the event's time and dates the
commit now. An acknowledgement alone reserves from the freeing allowance,
so a full pool takes it. `kurafsd` (`cadence.rs`) runs a health turn only
outside a hold (any waiting approval since 6G-R, within the K-I2 budget; an
acknowledgement made under one is owed), alternates it with a busy worker, gives it the
first turn after every drain commit, and applies owed work for at most
250 ms at a clean stop. `NOTICE` (`health/notice.rs`, routed in `conn.rs`)
names the file to its owner (owner ruling 2026-12-18) by its current path
under the owner's current rights, escaped (`\u{…}`), at most 160 bytes, or
`(file no longer reachable)`; `Notice::text` in `sumi-proto` shows
"NAME repaired" or "NAME damaged". Tests: serve `health::tests` with
`live::`, `notice::`, `pressure::` and `loss::` (queue losses counted durably, rewritten contents, service storage and unreadable files alerting, owed acknowledgements in order); `kurafsd`
`maintenance::dispatch::tests::health`; `sumi-proto` `kura::tests::notice`;
engine `tests::repair_worker::subject`, `tests::repair_worker::health` and
`tests::health_space`. Guide: `docs/kura.md` "Pool health and maintenance".

6I-9 diagnosed faults (owner ruling (c) of 2026-12-19; K-I2): a completed
`kura check` whose result is not clean calls `Pool::note_diagnosed_fault`
(`integrity/fault.rs`, nothing in a preview pool) from `poll_check`, after
the cut and mount checks. The pool is Degraded at once. The scan still
writes nothing; on a writable mount `fault_unwritten` makes the next
ordinary commit due, and that commit writes the known-fault mark at
`(0, 38, 2)`, so the state survives a restart; a read-only mount keeps it
in memory only (lost at unmount, a K-I2 gap). No repair is queued and no
row written, and the repair epoch is left alone (K-M1); a scrub job open
at the note ends unresolved through the integrity cache's diagnosis count
(taken when the job began), even after a commit let a standing mark
absorb the flag, so it can neither discharge nor retire the mark. A clean
check clears nothing, a verified repair clears nothing; only a covering
clean scrub retires the mark (ruling (d)). The
check's report adds "The pool stays degraded until a scrub completes
clean." The check raises no alert of its own: the Degraded transition
alert of ruling (a) will cover it. A finding about allocation only may
have no repair path in Stage 6, so such a pool stays Degraded until
recovery. With it, the clock-fix minors: `wall_stamp` lives in
`snapshot/timing.rs` and dates copy and protection changes, the integrity
checkpoint, scrub records and health events alike. Tests: engine
`tests::repair_worker::fault::diagnosed`, `protection::control::stamp_tests`;
serve `maintenance::tests::diagnosed`; `kura` `maintenance::end_tests`
(the findings report shown as sent).

6I-10 read-only findings in memory (owner ruling (b) of 2026-12-19, design
Q10; K-I1): `Store::observing`, off by default and never copied by
`reader`, `map_reader`, `fork` or any view built with `view_with`, cleared
by a reload. `Pool::observe_read_only_mount` (`integrity/read_only.rs`)
turns it on, refused `Invalid` unless the mode is `ReadOnly`, the store is
read-only and the pool has not failed; `observing_in_memory` reports it.
On such a mount `read_for` builds the per-copy fault mask and the read path
(`data.rs`) builds the file identity, so reads record bad copies, damaged
units and dated coverage; a fault no live file carries (metadata, a
snapshot read) sets the in-memory known-fault flag, as an unattributed
request does on a writable mount. `repairs.observe` stays writable-only
(the queue of a read-only mount is never bound either), and every
checkpoint, mark, filter, ring and notice path keeps its read-only gate, so
nothing is queued or written. The evidence guard (`integrity/evidence.rs`)
holds the flag off while it resolves a file, so a status page records
nothing. Serve: `Fs::observe_read_only_mount`, and the report adds
"Findings are kept in memory only (read-only mount) and are lost at
unmount." `kurafsd` opts in when its pool opened `ReadOnly`, and its maintenance
scheduler then runs and wakes for no job (each would write, and the
refusal would have stopped the service); the test argument
`mount_read_only` opens it so (no maintenance recovery is resumed) for row
I07's guest evidence. `kura status PATH` also asks the public
state and adds "The pool is read-only: this evidence is not saved." when it
is read-only. No wire change. Tests: engine
`integrity::tests::read_only_mount`; serve
`tree::integrity::tests::read_only`, `maintenance::tests::memory`;
`kurafsd` `decide::tests::mount_read_only_arg`,
`maintenance::dispatch::tests::read_only`; `kura`
`integrity::tests::a_read_only_pool_says_the_evidence_is_not_saved`. The
findings are lost at unmount (K-I1 gap, which follows from ruling (b)).

6I-11a alert source and wire (owner ruling (a) of 2026-12-19; K-I4): the
`kura::ALERT` wire (0x1128) in `sumi-proto` (`kura/alert.rs`: `Wait`,
`Wake`, `Alert`, `Alert::text`, reserved classes accepted) and the
in-memory event source `Alerts` in `sumi-kurafs-serve`
(`health/alert.rs`), owned by `Health` (`Health::with_alerts` took the
run's random instance; 6I-11b replaced it with `Health::new(pool,
Instances)`, one instance per audience). Degraded, Stopped and ReadOnly come from
`Alerts::observe_state` on entry (the first observation counts, so a
pool that starts Degraded alerts once per start); Damage from
`Health::note` (`NoSource`, `Unresolved`) and repeated damage, raised at
the next observation; `Alerts::fail` emits Stopped once per start
whatever the rate limit says. One alert per class per pool per 3600 s of
monotonic time, state-class repeats carried in `suppressed` (Damage
repeats dropped, never counted or deferred: `suppressed` zero); a ring
of 16; a per-uid notice count (256 uids, the oldest evicted and then read as
bumped), bumped only when a file notice is recorded. `Alerts::answer` is
pure, so delivery never changes emission; `Waiters` keeps one parked
wait per connection. Audience (owner ruling 2026-12-19, "Admins
only"): Damage alerts go only to administrator sessions (privd's
`kura.maintenance` policy, never uid 0), state alerts to every
logged-in session, redacted; 6I-11b builds the separate audiences.
Defaults until the owner says otherwise: no "resolved" class; `pool` 0
on the wire; Stage 5 notices not pushed; the rate limit not persisted (a
K-I4 gap); a failure forces one Stopped per start, even inside the hour.
`Alerts::changes` moves on every alert and owner bump, and `kurafsd`
must call `Waiters::ready` whenever it moved, after both the health turn
and `observe_state` (or `fail`); a wait whose `after` is beyond the
newest sequence is answered at once from the oldest kept. Tests:
`sumi-proto` `kura::tests::alert`; serve `health::tests::alert`.

6I-11b audiences and `kurafsd` routing (K-I4). `main.rs` split first,
behaviour unchanged (`mount.rs`: the clock, the pool's open with its
mode and the read-only opt-in, the homes at start, the policy read;
`cadence.rs`: the timer, the drain commit, the hold and the health
turns; `serve.rs`: the loop, `STOP` and the no-pool state). Audiences
("Admins only") in the serve source: `Everyone` and `Admins` feeds, each
with its own random instance (`Instances`, required by `Health::new`; no
default), ring of 16 and sequence; state alerts go to both, Damage to the
administrators' only; rate limits, `suppressed` and `changes` stay
shared; `Waiters::wait` answers before it parks (one per connection, a
cap per uid); `Alerts::fail` drops damage noted since the last tick, so
Stopped answers every parked wait. The administrators (`admins.rs`):
whoever `privd`'s policy (`/boot/etc/policy.conf`, `sumi_policy`) lets
approve `kura.maintenance`, on the request's stamped uid and groups,
never uid 0 as such; names resolved at start from the `etc` volume's
`passwd` and `group` (else `/boot/etc`'s); an unreadable policy or an
unknown group makes nobody an administrator, logged. `ALERT` is taken on
`NOTICE`'s connections with its checks (the sender's own stamped
connection on `/home` itself; the uid and the audience are the
stamp's), answered now or parked as a deferred reply
(`Kurafsd::alert_waiting`, 8 per uid, else `BUSY`, counted in the
measured connection cost, dropped on close). At the top of every loop
pass the shown state (`Fs::state`, now public) and the validated wall
time feed `observe_state`, and the parked waits are asked again when
`Alerts::changes` moved. The instances are random at start (clock
fallback). Every exit 5 while serving goes through `serve::fail`: Stopped
recorded, parked waits answered, then the exit. Tests: serve
`health::tests::alert::audiences`; `kurafsd` `admins::tests`,
`alert::tests`, `open::tests::connection_cost_is_measured`. Defaults
until the owner says otherwise: group membership from the stamp alone
(no `accountd` lookup); at most 8 parked waits per uid; the policy read
once per start; `Alerts::fail` dropping damage noted since the last tick
rather than raising it after Stopped. Gaps (K-I4): a policy or name
change waits for `kurafsd`'s restart; a user removed from the
administrator group keeps getting Damage alerts until a new login; after
an audience change a client's cursor reads as foreign, as after a
restart. The clients (sumi-rt, appd and the panel, `fude`) came in
6I-11c; guest evidence is owed on row I07.

6I-11c alert clients (owner ruling (a) of 2026-12-19 and "Admins only";
K-I4, Delivery). `kura::alert::follow` in `sumi-proto` keeps the client's
state without system calls (`Follow` over a `Link`, host-tested with a
fake link): the first wait registers (instance zero, no replay) and its
answer asks for the owner's notices (the login delivery) and gives the
public state once when it is not Healthy (the login catch-up, no ring
replay); any answer from another instance (a restarted service, or the
caller's audience changed) is `Restarted`, starts the cursor from zero
and takes the new feed's oldest kept alert, as the service answers a
foreign cursor; a transport failure closes the connection and reopens it
after a pause doubling from 100 ms to 10 s, sending the cursor it held;
a timed-out wait closes its connection; `UNSUPPORTED` or access denied
in the `ALERT` answer is returned, not retried, and only that refusal
ends a follow, while a failed open of /home is retried with the pause
like any transport failure; `poll_nowait` for consoles. A client never
names its audience and never assumes Damage arrives (a non-administrator
never gets it). `sumi_rt::kura::Follow` is the real link on the session's
own /home connection. appd runs it on a third worker thread (mailbox of
8, a user packet on its port, as `driver/watches.rs`) and keeps
`kura_feed::Feed`: at most one item unacknowledged at the panel, alerts
before notices, a notice hint fetched through `NOTICE` when the panel is
free, `KACK` id 0 local and a notice's id passed to `kurafsd`, then the
next notice until none is left. The panel takes a new appd message,
`KURA` (id u64, length u8, text of at most 96 bytes,
`sumi_exchange::kura`), reads into 256 bytes, shows an item for 12 s
once drawn, keeps one more behind it and answers `KACK` for each
(`sumi_shell::storage`). The `SUMI_KURA_ID`/`SUMI_KURA_TEXT` start-up
variables are gone: the feed's first fetch replaces them. `fude` asks
once (`NOWAIT`) before each prompt and prints alerts, the catch-up state
and the owner's notices by `Notice::text` and path (`fude::alerts`), no
longer `(item N, time N)` and no longer at shell start. Parked waits: one
per desktop session (appd's worker), none for the panel or `fude`
(`NOWAIT` never parks), so a uid stays far below `kurafsd`'s 8. Tests:
`sumi-proto` `kura::tests::follow`; `appd` `kura_feed::tests`;
`sumi-exchange` `kura::tests`; `sumi-shell` `storage::tests`; `fude`
`alerts::tests`. Guest evidence waits for row I07.

6I fix wave (review minors since 255e42cc): a login catch-up whose state
cannot be read is asked again after each later answer (`Follow`); a
refused open of /home is retried with the pause, not taken as a
refusal; an item appd could not write to the panel is offered again
(`Feed::unsent`: an alert first in line, a notice kept and shown again
without a second fetch); control, format and other invisible characters
are escaped as `\u{…}` (`sumi_proto::kura::notice::hidden`), by the
service in Stage 5 notice details too (`stage5_detail`, defence in
depth), by the panel's `KURA` item and by `fude`, and the panel item's
and a Stage 5 detail's length cut never splits an escape (`cut_shown`;
a long file path's middle cut still can, a recorded gap); a `kura check` with findings on a
read-only mount ends "The pool is read-only: these findings are kept
until it is unmounted."; and a notice kind above 22 (`LAST_REASON`,
newer than the client's build) decodes as "Storage notice" so it is
shown and acknowledged, while every reason from 1 to 22 that owners do
not get still never decodes. That last is a choice for the owner to see:
the spec leaves unknown kinds to the client.

Open, to settle before 6I closes:

- Guest evidence is required before 6I can close (the exit line above and
  qualification row I07): no guest test yet records a health event,
  delivers a notice at login, retries an acknowledgement or shows the
  read-only warning through `kurafsd`'s main loop.
- Owner rulings, 2026-12-19:
  - (a) Immediate alerts: deliver at once, as ZFS's zed does. Pool and
    device events (the pool turning Degraded or Stopped (failed), the read-only
    warning, unrecoverable damage) alert the administrator immediately,
    at most one alert per event class per pool per hour. Damage alerts
    go to administrators only; state alerts to every logged-in session,
    redacted (owner, 2026-12-19: "Admins only"). Owner file
    notices stay, and delivery at login or shell start stays as the
    catch-up. The source and the `ALERT` wire are built (6I-11a), the
    audiences and `kurafsd`'s routing too (6I-11b), and the clients
    (6I-11c: the panel at once, a console at its next prompt). Guest
    evidence waits for row I07.
  - (b) A read-only mount keeps its health findings in memory (design
    Q10). Built in 6I-10 (the mount's opt-in, `Store::observing`); lost
    at unmount (K-I1 gap). Its guest evidence (row I07, `mount_read_only`)
    waits for guest runs.
  - (c) A completed `kura check` that finds faults turns the pool
    Degraded. Built in 6I-9.
  - (d) Scrub as ZFS does: only a clean scrub clears the known-fault mark;
    a verified repair does not. This is the current behaviour (K-I2,
    Known faults).
- Restart-durable retries and owed acknowledgements, saved-version
  notices and history, code 22 on the shipped service, and `dispd`
  display (K-I3 gaps).

## 6J · Independent rescue startup · R01, I04

- [ ] Inventory both architecture entry paths, early input and boot image
  dependencies in `xtask` and `user/init`. Prove held Shift is observed
  before automatic pool mutation in the guest. The host `sys` refresh is
  carved out: it runs before QEMU, cannot see the key, and is governed by
  the safe-refresh conditions in the recovery contract's "Host and guest
  ordering" (owner Q1). Cover both host launchers, guest purge resume, failed normal startup
  teardown and error paths that formerly prevented guest launch.
  (6J-1, host launcher half done: 6F made both interactive launchers
  attach the run disk as found; 6J-1 pins that with tests and, by owner
  ruling Q1, adds a guarded `sys` refresh under the lock before launch
  (safe disks only, `sys` only, no replay, no creation). The inventory is
  in the recovery contract. Held-Shift proof, guest purge resume and
  teardown are still open, so the box stays open. 6J-5 built the failed
  normal startup teardown (`sumi_supervise::boot::Teardown`, host-tested;
  `init`'s side has not run in a guest). Not yet run in a guest: no `cargo xtask run` or ARM boot of a refreshed disk has happened. Host tests only: `attach_tests` (1), `refresh_tests` (11, including the full disk, new alias, read-only-only, not-sealed and Degraded cases), `purge_tests` (1, a genuinely resumable purge) and two ARM tests (`disk_use`, `attach_existing`).)
- [ ] Boot the minimal console and Fude without installed services or a
  usable pool. Restrict raw devices to storage authority. Test absent,
  blank, busy, stopped and degraded disks and failed early services.
  (6J-5: `init`'s boot decision, the rescue stage and its automatic
  fallback are built, with each storage class, a timeout and the second
  stage's failures host-tested, and `sumi-blk` admits one writer alone or
  readers. 6J-5 itself starts no console and no Fude, and nothing has run
  in a guest, so the box stays open. 6J-6 adds the console (`console1`, `rescued`),
  the placeholder menu, Fude and `ramfsd` to the rescue stage and the boot
  module, host-tested; 6J-6b runs the console as its own unprivileged
  identity; still no guest run.)
- [ ] Add menu navigation, reasoned disabled actions, target-bound
  confirmation and independent read-only inspection. Exercise cancellation.
  (6J-7: the menu and its reasons are built and host-tested; inspection,
  check with progress and cancel, and the read-only rewind preview are
  built but switched off pending the owner (unseen ruling 19 of 6J-7: owner
  ruling 20 and the 6I audience); the trial action is not built (unseen
  ruling 1), and nothing has run in a guest, so the box stays open.)

6J-3 startup Shift latch (recovery spec "Entry and trust"; owner ruling
2026-12-19, Q4; invariant D16): `dispd`, the only keyboard reader (D7),
latches once per boot whether Shift was held (`dispd::shift::ShiftLatch`,
`user-std/dispd/src/shift.rs`). The latch starts with `dispd`; the window
is `SHIFT_WINDOW_NS` (1.5 s) from the keyboard's first successful open,
and with no open within `KEYBOARD_WAIT_NS` (3 s) of the start the answer
is NoKeyboard (a later keyboard changes nothing). At the close the answer
is Held if either Shift had a key-down or an autorepeat with no key-up
after it, else NotHeld (down then up is not held). Events count by their
own kernel time stamp, so one stamped at or after the close never counts;
an `InputReset` or a lost keyboard inside the window forgets every Shift
seen down. The first poll at or past the deadline decides and nothing
changes it after. The clock is passed in (`now`), so host tests use a
fake one. `dispd`'s own start is not delayed: its loop wakes at the
latch's deadline, logs `startup key: held|not held|no keyboard` once, and
answers. The wire is `STARTUP_KEY` (0x870, screen range, past the notices'
0x860–0x861; `sumi_proto::screen::startup`): the request `StartupKey` is
a bare header (status OK, no flags, no body, no handles), the answer
`StartupShift` one byte, 1 Held, 2 NotHeld, 3 NoKeyboard; anything else,
a refusal status or a trailing byte is `BAD_MESSAGE`. A request before
the decision is kept (at most 8, else `BUSY`) and answered at the
decision. It is init-only as the notice node is: `dispd` publishes
`startup-key:/admin/display/startup-key` (`sumi_config::STARTUP_KEY_NODE`)
in the five configurations that start it, `Config::check` refuses any
view that keeps it, a path inside it or one above it, the leaf is only a
forwarded open of `""` on the node (`Access::StartupKey`), and
`STARTUP_KEY` on any other `dispd` connection is access denied before its
bytes are read (`dispd::shift::ask`). `init` is unchanged: the codec is
its client, and the call and the boot decision are 6J-5. Tests: `dispd`
`shift::tests` (17: the ruling's numbers, held, not held, down then up, one Shift still down,
up alone, a repeat as held at attach, a late keyboard at and after 3 s,
no keyboard, a keyboard just before 3 s moving the deadline, events after
the window and after the decision, first attach only, lost history, the
top of the clock, and what each connection's request gets),
`access::tests::only_a_forwarded_leaf_on_the_startup_key_node`;
`sumi-proto` `screen::startup::tests` (5: the ordinal, the request, each
answer, all 256 answer bytes, refusals, flags and ordinals);
`sumi-config` `startup_key_node_kept_by_none` and `shipped_configs_load`.
18 mutants (the window, the deadline edge, the close edge, repeats,
releases, losses, first attach, the poll edge, the right Shift, the three
`ask` gates, the forwarded-open rule, both status checks, byte 0, the
config rule, a configuration without the node) all fail them.
Gaps: no guest run has timed the window or the answer; virtio-input
sends no autorepeat and drops events from before `dispd`'s open, so a
Shift held since before the keyboard attached is seen only if the user
presses it within the window (a PS/2 keyboard's typematic repeat is seen);
no driver reports held keys at attach; `dispd` serves nothing until its
device opens return (up to 10 s each, unchanged), so with no keyboard
the answer comes when its loop starts, and 6J-5's deadline must allow
for that; a restarted `dispd` latches again from its own start.

Exit when keyboard recovery and automatic fallback reach an interactive
console without a full scan, installed system, network or credentials.

6J-2 rescue model (item 3, the pure part; contract "Admission before root
selection" and "Menu and confirmation"): the host-tested `no_std` crate
`crates/sumi-rescue`, with no I/O and no dependency. `decide(Shift, Storage,
SecondStage)` returns `Startup::Normal` or `Startup::Rescue(Cause)`: a
storage report that cannot support a normal start keeps its own cause even
with Shift held (missing device, unreadable media, blank, invalid partition
table, no Kura partition, no readable label, incompatible format, damaged
pool, active guard, ambiguous guard, no safe root, failed storage service);
then Shift is `Asked`; then a second stage with no system, an unusable
system configuration, missing account storage or a fresh installation.
Degraded starts normally, and so does a read-only pool, with the system-wide
read-only warning (owner ruling Q5, 2026-12-19); Shift on a read-only pool
opens rescue as `Asked` with read-only access. The module documents how
`NoPool`, `OpenError`, the Q3 states and the startup wires map onto
`Storage`, including the startup wires: a serving `kurafsd` that reports
Q3 `Stopped` or `Unavailable` (6J-4a sends `Stopped(Failed)`, the pool
failed while serving) is `ServiceFailed`, not `NoSafeRoot`, whose cause
would hold the disk (the contract names no state for it); `STARTUP_KEY`
`NoKeyboard` (6J-3) is not held (owner ruling Q4);
`STARTUP_STATE` `Pending` waits and a timeout is `ServiceFailed`;
the classification lives in `kurafsd`'s `decide::classify` (6J-4a), whose
`STARTUP_STATE` report the caller maps variant by variant.
`Access::of` gives what rescue may do: Unavailable, Stopped (both guards, no
safe root, a damaged pool, so nothing is formatted over a damaged source),
Unknown after a failed service, Uncertain (unreadable media, a damaged
partition table, a Kura partition whose labels do not read or decode, or an
unsupported, perhaps newer, pool: a pool may be there, so nothing is read,
formatted or erased), NoPool (blank, no Kura partition), ReadOnly and
Admitted. Each cause and access mode has a
plain explanation. The `Menu` keeps all 16 actions of the four groups
visible; a disabled one carries its `reason`, a safety reason before the
version, and `gate` (also `Menu::item`) is the same check for the shell.
Actions of 6K–6M and rescue repair say "Not available in this version."
(owner ruling, Q3 default, 2026-12-19). Provisioning follows a separate
`Install::Fresh` input, the validated fresh-install state, so Shift on a
fresh installation keeps it, and a missing account database never counts.
A stopping cause leaves only the shell, rescan, diagnostic history and
power, whatever access is passed. Up and down move one item and wrap,
disabled items take the focus, Enter returns an `Effect` (`Run` for an
action that needs no confirmation, `Confirm`, `Disabled`), Escape in the top
menu stays. Every action that writes (`Action::writes`: repair, export,
trial, rewind, reinstall, provisioning, format, erase) asks first. `Confirm`
covers both kinds, bound to a `Target` (device, optional pool, media
generation): an affirm prompt takes only `Answer::Yes`; rewind, format and
erase take `REWIND`, `FORMAT` or `ERASE` plus the short id of what is
destroyed (the pool's, else the device's on a disk with no pool), never a
plain yes. Both refuse Escape, an empty answer (the default) and a stale
target; a typed one also refuses the wrong case and any other text. Browse
and the shell show the physical console notice. Tests: `sumi-rescue` 46
(`startup::tests` 16, one per contract row, the truth table and the two
cross-checks; `menu::tests` 17; `confirm::tests` 13). 43 mutations, run one
at a time, each fail a test: 16 for I1–I4 of the quality review (at least
three each), 4 for the review's minor fixes and 23 earlier decisions; an
independent run of 33 found two more gaps (Enter on an affirmative writer,
the uncertain disk's write reason), now tested; the third review's two
(`NoLabel` formattable, provisioning on missing accounts) fail a test too. Later,
not in 6J-2: `Menu::new` from the storage report so a rescan re-decides, a
typed reason enum, a fixed `[Item; 16]`, `Confirm::new` by value, and the
target's preview identity (rewind root, format extent) before 6L and 6M
(for rewind answered by 6L-4 ruling 5: the preview's own phrase),
the device id's source (driver-reported; refuse an all-zero id), a `Result`
from `Confirm::new` to tell "no confirmation" from "no pool", whether an
export's target is its source or its destination, the explanation and
consequence text (the `rescue` menu program), and how init raises the Q5
read-only warning (from `Storage::ReadOnly`; `Startup::Normal` carries no
flag). Provisioning is refused for missing accounts whatever the install
input says. Known engine gap: `Open(NotKura)` after two failed label reads
(I/O or decode) is always reported as `NoLabel`, never `Unreadable`; either
way a pool may be there, so `NoLabel` is Uncertain and 6M's format
eligibility must never treat it as blank. Nothing calls the crate
yet: init, `rescue` and `kurafsd` will in the next 6J steps. The names
`sumi-rescue`, `rescue` and `rescued` are approved (owner ruling Q2,
2026-12-19: the defaults; docs/names.md).

6J-4a storage report (recovery spec "Storage report"; R96, K9):
`kurafsd` tells `init` how its start ended. The wire: `StartupState`
(`storage::STARTUP_STATE`, 0x1103, a bare header, no handles) on a
storage connection, answered `StorageReport` under the same ordinal, two
fixed bytes and no text: `Pending` (1; never sent today), `Mounted` (2;
Healthy, Degraded or ReadOnly, the `PoolState` bytes), `NoPool` (3;
NoDevice, Blank, NoPartition, NoLabel, Unsupported) or `Stopped` (4;
Unreadable, BadPartitionTable, Damaged, ActiveGuard, AmbiguousGuard,
NoSafeRoot, Failed); every other byte, a non-`OK` status or a byte more is
`BAD_MESSAGE`. The classes line up one to one with `sumi-rescue`'s
`Storage` (6J-2; `Stopped(Failed)` is `ServiceFailed`), which `kurafsd` does
not depend on; `sumi-rescue`'s startup docs give the variant-by-variant
mapping, and `NoPool(NoLabel)` and `NoPool(Unsupported)` may still front a
pool (uncertain access there, never blank). `decide::classify` maps every
`NoPool` variant; two are new: `Guard(Replay)`, a pool open refused at
one of the two purge guard blocks (`decide::opened`, by
`fence_blocks` of the partition), after the read-write start's guard
replay did not run (read-only mount: ActiveGuard), could not read
(ActiveGuard) or ran or refused its evidence (AmbiguousGuard); and
`Replay(Error)`, a replay that refused while the guards read clear
(AmbiguousGuard, or Unreadable for a disk error), which was `Disk`
before. Behaviour: a start that opens no pool never exits now. A
transient failure (`/dev/blk0` there but not opened, a disk error, a
replay that could not read) is tried again from the device's open,
5 tries in all, 100 ms after the first and doubling (`next_step`); then,
or at once for a definite failure, `kurafsd` stays up in the no-pool
state (R96, its line unchanged) or the stopped state, logging
`blk0: {why}; storage stopped ({cause}, {n} of 5 tries); nothing to log
in to until the rescue console` once. Both states serve alike
(`report::Unmounted`): the publish opens, a storage connection on the
storage node answering `StartupState` (any other request there `IO`),
and `IO` for every other open and request. A served pool answers
`Mounted` from `Fs::state`, or `Stopped(Failed)` if it failed. Guest
expectations: none change. The no-pool boot's lines are untouched; the
fenced boots (`kura_fence_check`) still find `blk0: pool: Damaged(Damage
{ addr: N,` in the new line, and no check expected the old `stopping (a
restart tries again)` or a `kurafsd` restart. Tests: `sumi-proto`
`storage::report::tests` (6), `kurafsd` `decide::tests::start` (4) and
`report::tests` (5); 17 mutations of the decisions each fail a test.
Gaps: `init` asks since 6J-5, in no guest run yet; the in-process retries have no
guest test; a failure after the open (homes on a failed pool, the loop)
still exits 5 and restarts.

6J-4b rescue mode (recovery spec "Entry and trust", "Admission before
root selection" and "Storage report"; R01, K9, K-R2): `kurafsd rescue`
starts the storage service for the rescue console without changing the
disk. `rescue` is a word alone (`decide::start_args`): with any other
word, a test argument included, it is a bad argument (exit 2), and a word
that only looks like it is the test arguments' error. The mechanism is the
argument because `services.conf` already passes one (`args =`): 6J-5
gives `init` a service entry of its own for it. `/dev/blk0` is opened
without `WRITE` (`blk::open_blk0` now takes the flags, named
`blk::RESCUE_BLK_FLAGS` (none) and `blk::NORMAL_BLK_FLAGS` (`WRITE`); the
driver refuses a write on such a client), and `rescue::ReadOnlyDisk`
refuses and counts every write and flush (`Io`) below the engine, from
before the partition table is read; the count is shared, so an open that
failed still reports it (`rescue::Refused::denied`). `rescue::open_read_only` reads the table and the Kura
partition as a normal start does and opens the pool `ReadOnly`:
`purge::resume` is never called, so there is no guard replay, no purge
resume, no repair, no maintenance and no commit. A guard that is not clear
keeps the pool closed (`decide::opened` with `Replay::NotRun`:
`Stopped(ActiveGuard)`, Stopped access); every other failure is
`decide::classify`'s after the same bounded retries
(`mount::open_with_retries`, now shared with the normal start, whose lines
are unchanged; rescue's end `rescue: nothing to browse`), so an uncertain
disk (unreadable, a damaged table, no label, an unsupported pool) is read
no further. With a pool it serves `conn::Rescue` over `rescue::Served`
(`rescue: pool on blk0 at commit {n}, read-only`): its supervisor may
publish only the tree nodes and `storage` (`rescue::rescue_node`; `admin`
and `control` are `NOT_FOUND`); every connection is confined
`dir::Access::ReadOnly`, so a write flag at an open and every request but
`READ_DIR`, `STAT` and `READ` answer `ACCESS_DENIED` (the server refuses
write flags first: `rescue::OPEN_FLAGS` is `NODE | DIRECTORY`); reads are
F1's; and a storage connection opens no service, limited or desktop
volume (`ACCESS_DENIED`), so there are no per-user mounts. Without a pool
it serves `report::Unmounted::rescue`: the stopped state, with the status.
It makes no home, reads no policy, keeps no versions, raises no alert and
commits nothing; `STOP` exits 0. The wire: `kura::rescue::STATUS`
(0x1129, the `kura` range's next after `ALERT`), the request `GetStatus` a
bare header on a storage connection (no handles), the answer
`RescueStatus` 28 fixed bytes: the storage class as `StartupState` gives
it (never `Pending`), a mounted byte, the pool's UUID, the commit of the
root it opened (the "generation": a commit number can recur after a
rewind, so it names the root for display, never a confirmation) and a
read-only byte; a pool exactly with `Mounted`, else 26 zero bytes; every
other byte string, a non-`OK` status or a byte more is `BAD_MESSAGE`.
`StartupState` answers the same class there. A mount's class is its health
from its recorded evidence, not `ReadOnly` for the mount
(`Fs::recorded_state`, new in `sumi-kurafs-serve`: `Fs::state` without the
read-only mount and warning), so a healthy pool gets `sumi-rescue`'s
Admitted access, as the model expects of a rescue that opens read-only.
Tests: `sumi-proto` `kura::tests::rescue` (6: the ordinal and the bare
request, every class in fixed bytes, a pool exactly with `Mounted`, zero
bytes and strict flags, all 65 536 class pairs, malformed answers);
`kurafsd` `rescue::tests` (7, every one on a device that fails the test on
any write or flush: the disk guard refuses and counts, and its count
outlives it; a healthy mount is read-only and a session of reads writes
nothing with nothing refused below the engine, every change through the
view is `ACCESS_DENIED`, only the rescue nodes publish, the storage
connection's answers, a genuine interrupted purge is left resumable and
stops with no write even tried, and each class against
`sumi_rescue::Access`, a dev-dependency, with no failed open trying a
write), `decide::tests::rescue_is_a_word_alone` and
`blk::tests::rescue_opens_blk0_without_write_and_a_normal_start_with_it`;
`sumi-kurafs-serve`
`management::maintenance::tests::degraded::a_failed_pool_is_stopped_by_its_state_and_its_record`
(a failed pool is `Stopped` to `state` and `recorded_state`, with or
without the read-only warning; a read-only mount is `Healthy` recorded; a
degraded pool stays `Degraded` recorded under the warning). 22 mutants (the disk guard's
write and flush passed on or dropped, a writable open, a replayed guard,
no confinement, no intercept, any node, `admin` as a rescue node, a write
open flag, storage opens `UNSUPPORTED`, a handle on `GetStatus`, health
from the mount mode, the read-only byte, three of the argument rule, the
rescue no-pool node rule and its status in a normal start, and three of the
wire's rules) all fail them. Of 7 later ones (the verifier's gaps): a
guard replay before the read-only open whose writes the disk guard
refuses, each flag constant's write bit flipped (3), `recorded` without
its failed arm and `recorded_state` as `state` all fail them; `state`
without its failed guard survives, equivalent: a read-only pool does not
fail through the library's public calls, so a failed pool is always
read-write. That `mount.rs` passes the named flags is guest-only. Not built here: `init` starting it
(built in 6J-5, below: the rescue stage's entry with `args = rescue`
publishes the tree nodes under `/pool` and keeps `storage` in `init`'s
view; not run in a guest), and the menu (6J-7). Gaps: the contract's passwordless read of every safely
readable volume, `/pool/var/private/accountd` included, is not built: F1
still decides each read, no service volume is published, and the
console's identity is for 6J-5 to 6J-7; no guest run; a pool that reads
but would refuse a writable open (an unknown `ro_compat` bit, an exhausted
ledger) reports its recorded health, so 6K–6M's writers must refuse it at
their own writable open; `GET_SNAPSHOT` is refused, so nothing on `/pool`
runs.

6J-5 boot decision and rescue stage (recovery spec "Entry and trust",
"Storage report"; owner rulings Q3–Q6; invariant K-R3): `init` decides
how the system starts and starts the rescue stage instead of the normal
one. **The rescue stage** is `/boot/etc/rescue.conf`
(`user/conf/rescue.conf`, `sumi_config::RESCUE_CONFIG`), staged in the
normal ramdisk alone (`xtask` `image::config_files`; the test images carry
none and start as before). `sumi_config::rescue_stage(first, rescue)`
parses it and checks it with the first stage: the first stage must load
alone and have `kurafsd` as a direct child of `init` publishing
`storage`; the rescue stage must have `kurafsd` with exactly
`args = rescue`, publishing only the tree's nodes (`RESCUE_NODES`) and
`storage`, the tree's below `/pool` (`RESCUE_POOL`; never at `/sys`), and
`storage` itself; services only (no supervisor), no `storage =`, programs
under `/boot`. A rescue node with a first-stage node's name replaces it;
both must be direct children of `init`, the replaced one may not be the
Shift node's publisher (`dispd`), and the replaced nodes must be the first
stage's last direct children, so holding them back changes no other
node's order. The kept first stage and the rescue stage are then checked
as one file. The shipped stage replaces `kurafsd` alone, with the normal
one's `ns`, limits and `stop_wait`, and no code authority; `rescued`
(6J-6) and the menu (6J-7) are comment placeholders. **The decision** is
`sumi_supervise::boot` (host-testable; `init` is `no_std`, `test = false`)
over `sumi_rescue::decide`: `Boot::new` asks the Shift answer when the
first stage publishes `/admin/display/startup-key`; Held goes to rescue
(`Cause::Asked`) before `kurafsd` starts (nothing has written: no
teardown); otherwise `init` starts the held `kurafsd`, reads its
`StartupState`, and NoPool, Stopped or no report goes to rescue (Q5);
Healthy, Degraded and ReadOnly start the second stage, Degraded and
ReadOnly with a `boot: the pool is …` warning line; a second stage whose
file does not open (NoSystem) or does not load or cannot be supervised
(BadSystemConfig) goes to rescue; so does, later, the supervisor giving
up on the second stage's direct `init` child with `storage = own` that
publishes `/svc/accounts` (`accountd`; AccountsMissing). Every ask is
bounded and serves `/boot` while it waits: `NOT_FOUND`, `UNAVAILABLE`,
`BUSY` and a closed peer are asked again 50 ms later, anything else ends
the ask (`asks_again`, `try_of`, `Asking`). The Shift wait is 40 s
(`SHIFT_WAIT_NS`: more than `dispd`'s worst start, 5 s for its claim and
3 × 10 s for device opens, plus Q4's 3 s and 1.5 s) and no answer counts
as not held; the storage wait is 30 s (`STORAGE_WAIT_NS`), `Pending`
waits, and no answer is a failed storage service (Stopped). **The
teardown** (Q6) runs when the decision comes after the held `kurafsd`
started: the desktop group, the second stage and the held nodes are
stopped, each last started first (reason `ACTION_REBOOT`), `stop_all` now
returning the children it killed. If `kurafsd` was killed (it did not
exit within its `stop_wait`) the result is the screen; else `init` probes
`/dev/blk0` without `WRITE` for at most 2 s (`DRAIN_WAIT_NS`, every
50 ms): admitted (or no device) is in place, `BUSY` past the deadline or
any other refusal is the screen (`Teardown`). In place, `init` closes the
dead storage connection, starts the rescue stage and reads the rescue
`kurafsd`'s report; on the screen it logs `boot: restart holding Shift
to open the recovery menu (<why>)` and starts nothing more. **The
console's access** (the 6J-4b review): after a fallback the menu's access
is the stricter of the normal and the rescue report
(`Access::stricter`; a pool one saw and the other did not is Uncertain);
with Shift held there was no normal report, so the cause and access come
from the rescue report alone (`Boot::rescue_report`); `init` logs
`boot: rescue for <cause>, access <access>` for 6J-6/6J-7 to carry.
**Exclusive opens** (`sumi-blk`): one writer alone or any set of readers;
a closing client with requests in flight still counts, so an admitted
reader proves the last writer drained (the probe above), and the shipped
views keep `/dev/blk0` from everyone but `kurafsd` (K10), so in rescue
the read-only `kurafsd` holds it alone. Tests: `sumi-config`
`rescue_stage_replaces_the_storage_service`,
`the_shipped_rescue_stage_loads`, `rescue_stage_kurafsd_is_rescue_mode_only`,
`rescue_stage_needs_the_first_storage_service`,
`rescue_stage_replaces_only_the_last_direct_children`,
`rescue_stage_is_checked_with_the_kept_first_stage`; `sumi-supervise`
`boot::tests` (14: Shift held, only Held is held, NoKeyboard, each
storage class with its warning, a timeout, a second stage missing or
invalid, account storage given up, the shipped account service found,
every report variant, the stricter access, teardown in place or the
screen, only the storage service's kill counts, the ask statuses, the
probe's refusals); `sumi-rescue` `access::tests::the_stricter_of_two_reports_wins`;
`sumi-blk` `eight_readers_share_the_disk`, `a_writer_is_exclusive` and the
random test's exclusivity check; `xtask` `each_ramdisk_has_its_config_files`
and the no-pool script's pin. 36 mutants (the Shift override and its
reading, each fallback trigger, the timeout, the accounts rule, each
teardown branch, the kill check, the probe and ask classifiers, the
stricter access, both exclusivity halves, and eleven of the rescue
stage's rules) all fail them. Guest-only, untested: the `init` wiring
(`user/init/src/rescue.rs`, `go_rescue` and the boot loop in
`main.rs`, `sumi_rt::supervise::ask_in_view`) compiles for both targets
but has not run; the no-pool boot script now expects the fallback
(`boot: rescue (Blank)`, `boot: rescue in place`, `rescue: nothing to
browse`, `boot: rescue for Blank, access NoPool`) and has not run since;
nothing has timed the waits. Gaps: no console shows the cause or access
yet, and the screen is a log line (6J-6/6J-7 give both a screen); a
rescue stage that does not load is logged (`rescue.conf:<line>: …`) and
the boot goes on without rescue; the probe proves drain only through
`sumi-blk`'s rule, so a driver that is not `sumi-blk`'s confirms nothing
more than its open; `accountd` giving up is the only late failure
watched (a crash loop of another second-stage service is not one);
after a teardown in place, a later `kurafsd rescue` failure restarts
it, with no second fallback.

6J-5b fix wave (the five reviews of 6J-5; invariant K-R3). **Liveness**:
`kurafsd` served nothing until its pool was open and its homes made, so a
start slower than `init`'s 30 s storage wait (a long guarded purge resume
under slow QEMU) was torn down, and the next boot did the same. Now a
thread of its own (`serve::Early`, `starting.rs`) serves the nodes from
before the start: the supervisor's publish opens and storage connections
are taken, `StartupState` there answers `Pending`, every other open and
request `UNAVAILABLE` (nothing reaches a volume, a file or a service's
storage before the pool is open); when the start ends the thread stops and
each connection is offered to the handler that serves next (`hand_over`,
`replay`), one it refuses closed (`Server::close`, new). Rescue mode does
the same with its own nodes. In `init` the storage ask is
`Asking::renewing`: 30 s for the first answer, then each `Pending` renews
the wait by `PENDING_RENEW_NS` (30 s) while `kurafsd` stays alive; no
total bound. **Child exits during the asks**: every ask now also takes the
asked service's liveness (`Children::alive`, new: its process has not
exited, looked at without waiting); a `dispd` that is not running ends the
Shift ask at once (not held, `GaveUp::Gone`), a `kurafsd` that is not
running is a failed storage service, as before but sooner. **Second-stage
failures**: only `NOT_FOUND` is NoSystem (and, since the verifier fixes
below, `UNAVAILABLE` while `kurafsd` runs); `UNAVAILABLE`, `IO`, a timeout or
a closed peer at the open or the read is ServiceFailed (`open_failure`,
`read_failure`, `SecondFailure::StorageFailed`, `Decision::second_failed`);
anything else (`ACCESS_DENIED`) is BadSystemConfig. **Splash progress**
counts the first stage's services by name, so the held `kurafsd` (index 0
of its group) no longer collides with `devd`. **Probe**: `UNAVAILABLE` is
busy until the deadline, only `NOT_FOUND` is no device, and the line says
which (`boot: rescue in place (drained|no device)`). **API for 6J-6**:
`sumi_supervise::boot::Boot` is `Decision`, `Unsafe` is `NotInPlace`;
`Step::InPlace` carries its probe; `Decision::without_second` models a
first stage without `/sys`, and `Next::Stay` is logged (`boot: decision
input out of turn`); the boot loop and `go_rescue` moved to
`user/init/src/boot.rs` (`Stages::decide`, `Stages::go_rescue`, which
returns the cause and access; `init` keeps them in `Decided` beside the
decision). **Smaller**: `rescue_stage` refuses the code authority on the
rescue `kurafsd` and any rescue node that replaces nothing unless
`RESCUE_ADDED` (empty) names it; `etc/rescue.conf` is derived from
`RESCUE_CONFIG`; `sumi_config::ACCOUNTS_NODE` is the one `/svc/accounts`
for `sumi-config`, `sumi-supervise` and `init`; the teardown's `STOP`
reason stays `ACTION_REBOOT` (the lifecycle wire has only the two power
actions; no service the teardown stops reads it); `devdemo`'s opens and
`selftest`'s `/dev/blk0` reader opens retry `BUSY` (5 s); stale docs
fixed (`init`'s module docs, `system.rs`, `kurafsd`'s rescue paragraph,
`virtio-blk`'s line). **6J-4b gap**: `refused_counts_what_the_open_tried`
makes the rescue open try a guard replay between its two halves
(`rescue_partition`, `rescue_pool`; first a test-only hook, replaced in
the second verifier fixes) and sees `Refused.denied > 0`. Tests: `sumi-supervise`
`boot::tests` `pending_keeps_the_storage_wait_alive`,
`a_dispd_that_is_gone_ends_the_shift_ask`,
`the_second_stage_open_and_read_failures`,
`no_second_stage_runs_the_first_alone` (and the old ones on the new API);
`kurafsd` `starting::tests` (5) and `rescue::tests::refused_counts_what_the_open_tried`;
`sumi-config` `rescue_stage_adds_only_listed_nodes` and two more cases in
`rescue_stage_kurafsd_is_rescue_mode_only` (the code authority, a tree node
under `/admin`). 16 mutants all fail them: the renewal, `Pending` read as
"not yet", no `Pending` while starting, an open below a node while
starting, a refused connection kept, a closed one replayed, liveness
ignored, every open failure as no system, a storage failure as a bad
configuration, no storage failure seen, `UNAVAILABLE` as no device,
`without_second` ignored, the code authority allowed, added nodes allowed,
the list ignored, and the denied count not shared. Guest-only, untested:
the early thread (`serve::Early`, `hand_over`, `conn::Early`), `init`'s
`boot.rs`, the asks' liveness, the splash count and the `BUSY` retries
compile for their targets but have not run. Gaps: no total bound on the
storage wait while `kurafsd` answers `Pending`; a `STOP` during
`kurafsd`'s start is read once the start ends.

6J-5b verifier fixes. **Storage steps during the start**: `kurafsd`'s
early answers made `OpenStorage` and `OpenLimited` answer `UNAVAILABLE`,
which `supervise::storage_request` took as final, so a `storage = own`
service started right after `kurafsd` (`kurafstest` in the Kura image)
failed at once. `open_storage` now asks again every 50 ms within
`supervise::STORAGE_WAIT_NS` (10 s, the old wait) on `UNAVAILABLE` from
the storage node's open or the request (`sumi_supervise::storage_again`,
host-tested), through `Ctx::wait` (`supervise::pause`, now shared with the
keep wait). The other clients were checked (ruling 11). **No `sys`
volume**: an `UNAVAILABLE` at the second stage's open is NoSystem while
`kurafsd` still runs (its `/sys` publish refused, the mount dead) and
ServiceFailed once it is gone (`open_failure(status, storage_alive)`,
ruling 9). **Docs**: K9's storage report names the early window; the
`PENDING_RENEW_NS` docs say `Pending` shows only that the early thread
lives; K-R3's gap says a Shift-held reboot still reaches rescue. Tests:
`sumi-supervise` `a_storage_step_asks_again_while_kurafsd_starts`,
`a_dead_sys_mount_is_no_system_while_kurafsd_runs` and the extended
`the_second_stage_open_and_read_failures`.

6J-5b second verifier fixes. **Restarts**: a `kurafsd` restart (`restart
= always`) opens the early window too, and refusing every open below a
node with `UNAVAILABLE` broke what waited before 6J-5b (a `std` open waits
for ever; `kurafstest` rereads its note for only 5 s across the R62
restart). Now the window holds instead of refusing: `Server` gains
`Handler::holds` (a held connection is not watched, so what comes on it
waits in its channel) and `Server::release`; `Starting` holds the
published nodes and keeps a storage connection's other requests, with
their handles (`conn::HeldRequest`), at most `HELD_MAX` (32), and
`hand_over` gives the next handler the connections, then the held
requests in order (`to_serve`; the pool adopts each `OpenStorage`'s end
after it), then releases the nodes. `storage_again` stays, for the bound
and a dead mount. **Minors**: `open_storage`'s waits and retries share one
10 s deadline (it could take 20 s); a renew shorter than the first wait is
tested (the `max` in `Asking::after`); the rescue open is split into
`rescue_partition` and `rescue_pool`, so the test makes the replay
between them and no test hook ships. Tests: `kurafsd` `starting::tests`
`a_start_answers_pending_and_holds_the_rest`, `held_requests_are_bounded`,
`held_requests_are_served_in_order`, the closed-connection test with a
held request; `sumi-supervise` `pending_keeps_the_storage_wait_alive`
(the short renew).

6J-6 recovery console (owner rulings Q2, Q3, Q7; recovery contract "Entry
and trust"; invariant K-R4). **The rescue stage** (`user/conf/rescue.conf`)
adds three nodes, `RESCUE_ADDED` = `ramfsd`, `rescued`, `console1`:
`ramfsd` for the volatile `/tmp`; `rescued`, the console's login piece,
which publishes `/admin/login` as `logind` does on a normal start; and
`console1` (`consoled 1`, a direct child of `init` here), which hands its
session to it. `sumi_config::rescue_stage` now refuses the code authority on
every rescue node (`ramfsd` too: nothing written in rescue becomes code, so
only the boot module's programs run), any grant but `job` on a node the stage
adds, a `rescued` that publishes anything but `/admin/login` (`LOGIN_NODE`)
alone, and any other node that publishes it (`check_rescue_node`); K10's
raw-disk rule already keeps `/dev/blk0` out of every view but `kurafsd`'s.
No `logind`, `accountd`, `privd`, graphical session or network service is a
rescue node. **The boot module** (`xtask/src/user.rs`, `In::Rescue`,
`RESCUE_SET`): the shipped ramdisk alone gains `bin/fude`, `bin/kura`,
`bin/ramfsd`, `bin/rescue` and `bin/rescued`, second copies beside the `sys`
ones (Fude, `kura`, `ramfsd`), on both architectures; a program placed twice
is built once (`build_for` dedupes its `--bin` pairs). **The hand-off**: `init`
gives each start of `rescued` a channel as its bootstrap handle `rescue`
(`sumi_config::RESCUE_HANDOFF`; `boot::Handoff`, a wrapper of the hooks) and
writes one `sumi_proto::rescue::RescueBoot` (ordinal `0x1920`: the cause and
access as `Cause::byte` (fixed per cause from 1; 6L-2b's `NoDefaultSystem`
is 18) and `Access::byte` (its place in `Access::ALL` from 1; superseded by the second fix wave: fixed per mode from 1)) on it, then closes it: after
the rescue storage service's report for the stage's first start, at once
for a restart (`user/init/src/main.rs`: the rescue group's packets go through
`Handoff::new(&mut hooks, decided.rescue)`, the one change in that file).
`init`'s log line now names them (`boot: rescue for NoSystem, access
Admitted`). **`rescued`** (`user-std/rescued`, the logic host-tested in
`gate`, `handoff`, `screen`, `view`, `session`): on each handover it opens a
job on the console, puts it in front and shows the banner: "Sumi recovery",
`init`'s line, both explanations, `sumi_rescue::CONSOLE_ACCESS` (what anyone
at the console can read, said before any browsing), and "Press Enter for the
recovery menu." No password (ruling 2 below). Enter starts the menu
`/boot/bin/rescue <cause> <access>` when the cause is known and the menu is
in the boot module, else the recovery shell `/boot/bin/fude`; a menu that
exits with `sumi_rescue::MENU_EXIT_SHELL` (10) gets the shell at that
console's next handover. Each program runs as `rescued` in a job of its own
(killed when the program ends, then the console hangs up and hands over
again), with the console's handles moved to it and a view derived from
`rescued`'s: `/boot`, `/tmp` and `/dev/rtc0` when bound, and the read-only
pool below `/pool` only when the menu's Browse gate allows reads
(`handoff::usable` applies the menu's hold: a cause that stops the disk reads
nothing); never a raw device. The environment names the boot module alone
(`PATH=/boot/bin`, `SHELL=/boot/bin/fude`, `HOME` the working directory,
`TZ` from `console.conf`). **`rescue`** (`user-std/rescue`) is the 6J-7
placeholder: it prints `sumi_rescue::Menu`'s groups and actions, the later
ones with Q3's "Not available in this version.", and exits
`MENU_EXIT_SHELL`. `Cause` and `Access` gain `byte`, `from_byte`, `name` and
`from_name`; `Access::ALL`. Tests: `sumi-config`
`the_shipped_rescue_console`, `rescue_stage_keeps_the_raw_disk_from_the_console`,
`rescue_stage_console_rules` and the updated `the_shipped_rescue_stage_loads`,
`rescue_stage_adds_only_listed_nodes`; `sumi-rescue`
`bytes_and_names_round_trip` (both); `sumi-proto` `rescue::tests` (4);
`rescued` (15: the banner, every gate path, the first word standing, the
pool only where the menu browses, never a raw device, the menu's arguments,
the environment); `rescue` (2); `xtask`
`the_boot_module_holds_the_rescue_set` and the updated
`boot_module_is_the_early_set`, `every_tool_is_a_program_in_every_image`,
`fude_is_in_the_images_people_log_in_to`, `no_session_program_in_the_ramdisk`.
29 mutants fail them: in `sumi-config`, the code authority allowed in rescue,
any grant on an added node, `rescued` publishing more or not `/admin/login`,
another node publishing it, `logind` added, Fude given the raw disk through
`/dev`, `rescued` with the code authority; the cause byte off by one, the
access byte without its offset, access 0 and a non-zero `txid` accepted; a
later word winning, a closed hand-off still waiting; the pool kept whatever
the access, or for an unknown one, a path holding the disk not counted as
raw; no hold for a stopping cause, the raw access instead of `usable` (twice);
the menu without a cause, the shell for any exit code, for the shell too, or
not used up; no console notice; `PATH` past the boot module; the placeholder
always asking for the shell; `rescued` not in the boot module, the rescue set
in every ramdisk, no Fude copy. One equivalent survives (the placeholder's
exit code when the shell is disabled: the gate never disables it). Guest-only, untested: `rescued`'s program, `init`'s hand-off and the
console on screen compile for their targets but have not run; nothing has
measured the boot module's growth.

6J-6 verifier fixes. **The rescue `ramfsd`'s cap**: it had `frames:16384`
but no `args = frames 16384`, so it served the whole 65 536 (ruling 15);
`every_ramfsd_runs_with_its_frames` checks every `ramfsd` node of every
configuration in `user/conf` and `user/testconf`. **What the console reads**:
the banner and the menu's notice said every file on the disk, private files
and service data included; what is served is less (ruling 13): the
console's programs ran as root (the system account; superseded by 6J-6b), the rescue `kurafsd`
applies owner and mode as for anyone, so root's home folder and root's own
files can be read (with files open to everyone), other people's home
folders and their private files cannot, and no service volume is served. `CONSOLE_ACCESS`
now says what is served; the contract's passwordless read of private files
and service storage is **not built** and needs a narrow recovery-read
capability (no uid-0 gate), K-R4's gap. **The console without storage**:
`rescued`'s `ns` named `/tmp` and the pool, so a rescue `kurafsd` or
`ramfsd` that never bound meant no console at all; the new `ns_optional`
key (`sumi_config::Node::ns_optional`, `sumi_supervise::settle_keeps`,
`sumi-rt`'s `wait_for_keeps`) lets a start go on without those paths past
the 5 s keep wait (ruling 14). **Minors**: `init`'s hand-off no longer logs
a `PeerClosed` for a `rescued` that died before the report; the spec's 6J-5
status points at a 6J-6 status. Tests: `sumi-config`
`every_ramfsd_runs_with_its_frames`,
`rescue_stage_refuses_the_code_authority_on_a_replacing_node` (a `ramfsd`
that replaces one, not only added nodes), `ns_optional_rules` and the
extended `the_shipped_rescue_console`; `sumi-supervise`
`keep_wait_settles_without_optional_paths`; `sumi-rescue`
`browsing_and_the_shell_say_what_the_console_can_read` (extended);
`xtask` `a_program_placed_twice_is_built_once` (`std_pairs`). 12 mutants
fail them: the rescue `ramfsd` without its cap `args` or with a cap other
than its `frames`; `ns_optional` outside `ns` or in a supervisor allowed;
`rescued` allowed to wait for storage, or `/boot` required in its
`ns_optional`; the code authority checked on added nodes only; `settle_keeps`
dropping required paths, accepting a required miss, or stopping after the
first drop; the old whole-disk notice; the build pairs not deduped. **After 6L-2b** (rebased on 80bec3e8):
`Cause::byte` is a fixed table, the 17 causes keeping their bytes and
`NoDefaultSystem` taking 18 (`sumi_proto::rescue::CAUSE_MAX` = 18), so a
cause added in the middle of `Cause::ALL` renumbers nothing; its name is
`NoDefaultSystem`. With `Access::ReadOnly` it does not stop the disk, so
the console's shell and the menu's Browse read its pool
(`the_console_reads_what_the_menu_browses`). 6L-2b's close of a start's
extra handles when `held_job` fails removed K-R4's leak gap. 6 mutants fail
them: `NoDefaultSystem`'s byte colliding with 17 or past 18, an older byte
renumbered, its name wrong, `CAUSE_MAX` 17, `NoDefaultSystem` stopping the
disk.

6J-6 second fix wave (on staged 7bb357c8). **What the console reads,
corrected again** (superseded by 6J-6b): the console's programs ran as root, and a normal start's
`kurafsd` makes `home/root` for uid 0 (`0700`, root's), which the rescue
`kurafsd` (writing nothing, K-R2) serves read-only when it is there, so root's home
folder and root's own files are readable; `CONSOLE_ACCESS` now says so, and
that other people's home folders, their private files and service data are
not (ruling 13). **The banner** shows `CONSOLE_ACCESS` only when the access
after the menu's hold allows reads (`screen::reads`, the same test as the
view's pool), else "Nothing on the disk is read now." (waiting, lost, a
stopping cause, an access that reads nothing). **`ns_optional`** belongs to
the rescue stage alone (`Config::check`, `two_stage` and the first stage
refuse it, `check_stages`' `second_optional`) and never holds `/boot`, a
path in it or one holding it (`finish`); the supervisor settles keeps only
for a node that has some, reusing the look's directory listings. **Wire
bytes**: `Access::byte` is a fixed table like `Cause::byte`, and both tables
are pinned whole in their tests. **The placeholder** prints "Press Enter for
the recovery shell." and reads one line before it exits 10, so the listing
is not cleared at once. **Smaller**: `rescued` checks a console's session
handles before it makes a view (no view left over on that error); its
logins are a set; `check_std` uses `std_pairs`; `the_ordinal_is_free` scans
every literal `u32` constant of `sumi-proto`; `every_ramfsd_runs_with_its_frames`
fails on a configuration that does not parse (only `console.conf` and
`policy.conf`, other grammars, are skipped); `the_shipped_rescue_console`
pins `console1`'s view and limits; the rescue start (the first stage's
unheld nodes and the rescue stage) is in the reserves check. **Follow-up**:
`rescued`'s console handling (the handover, the session job, putting it in
front, the hang-up) duplicates `logind`'s; a shared console-session library
for both is left for later (6J-7 or after; listed in the phase 10 follow-ups). 20 mutants fail the tests: the
cause table's Asked and NoDevice swapped, the access table's Unavailable and
Stopped swapped or ReadOnly moved; the old notice text; the banner's notice
always or never shown, or judged without the hold or for any known access;
`ns_optional` allowed anywhere, in `two_stage`'s second stage, or refused in
the rescue stage; `/boot`, or a path holding it, allowed in it; `console1`'s
kernel bytes, frames or view changed; the placeholder without its Enter
prompt; the hand-off's ordinal on another constant; a service configuration
that does not parse. One is equivalent: `ns_optional` on a first-stage node
passes `check_stages` of the rescue start, but `rescue_stage` has refused it
already in the first stage's own `Config::check`. Not mutated: `rescued`'s
handle check before the view, the supervisor's skip of `settle_keeps` and
`check_std` (Sumi-only or `cargo xtask` code, no host test).

6J-6b the console as its own unprivileged identity (owner ruling 20 of
2026-12-19, below; invariant K-R4). **The identity**: uid and gid 90, no
supplementary group (`sumi_proto::rescue::RESCUE_UID`, `RESCUE_GID`; the
name `rescue`, `RESCUE_USER`, in `USER` and `LOGNAME` only). It needs no
account service, since `accountd` does not run in rescue; no account or
group may have it (unseen rulings 1–3 below). **How the console gets it**:
the kernel already offers it. `init` holds the identity authority
(`SPAWN_AS`), and a spawn with a null identity acts as the caller. So
`init` spawns `rescued` as the rescue identity (`sumi_config::NodeIdentity`,
the new service key `identity = rescue`; `sumi_supervise::spawn_identity`,
called first in `sumi-rt`'s `start_child`), and `rescued`, which gets no
authority, can start its programs only as itself. No kernel change. This is
narrower than a grant restricted to one uid: `rescued` holds no spawn-as
capability at all (unseen ruling 4, which compares Linux, Fuchsia and seL4).
`rescue_stage` requires the key on `rescued`, refuses it on every other node
and in every other configuration check (`check_stages`' `second_rescue`, the
renamed `second_optional`), refuses any grant but `job` beside it, a
replacing node included, and refuses a `rescued` that keeps anything at, in
or above `/admin`. A node with `identity` whose supervisor holds no
identity authority is not started, never started as its supervisor.
`rescued` checks its own stamp at start and exits with code 4 unless it is
the rescue identity. **The accounts files** refuse a record that uses 90:
a user's uid or primary gid, or a group's gid (`sumi_accounts::files::reserved`,
"the recovery console's number"). So `accountd` loads no such record and
xtask builds none; xtask also names the rule for a user's gid in
`accounts.local`. **The notice**: `CONSOLE_ACCESS` is now "Anyone at this
console can read, without a password, only files open to everyone. Home
folders, private files and service data cannot be read here." No more
root's home or root's files. **6J-6 review minors folded in**: ruling 1's
count (three lines and a comment), ruling 13's and the spec's "only when the
pool is read" (it shows when the access allows reads), the `CONSOLE_ACCESS`
doc comment, the line about 6J-5 that read "No console or Fude starts yet
(6J-6)", 6L-2 ruling 8 ("6J-7 or 6M"), the K-R4 gap on `kura` in rescue, the
placeholder's fixed install state (unseen ruling 9), `rescued`'s separate
reason for a hand-off message that does not decode, its `session N ended
(<code>)` log (the code, or `no code`), `rescue.conf`'s long comment line,
`view.rs` importing `sumi_config::session_view::VIEW_QUOTA_PAGES`, rustfmt
on `ns_optional_rules`, and a test that a replacing rescue node keeps
grants an added node may not take (`private`, `job app`, `log_source`).
Tests: `sumi-config` `rescue_identity_rules` (new), and
`the_shipped_rescue_console` and `rescue_stage_console_rules` extended;
`sumi-supervise` `only_the_rescue_console_is_spawned_as_its_identity`;
`sumi-accounts` `the_recovery_console_number_is_no_account`; `sumi-rescue`
`browsing_and_the_shell_say_what_the_console_can_read` (the text whole, and
none of root, "yet" or "Other people"); `rescued`
`only_the_rescue_identity_starts_programs` and the environment test
(`USER`, `LOGNAME`); `xtask` `bad_accounts_files_are_refused`. 24 mutants
fail them: in `sumi-config`, `identity` allowed outside the rescue stage,
`rescued` without it, another node with it, any grant beside it, `rescued`
keeping `/admin`, any word accepted as `rescue`, the key on every kind, the
identity's uid 0, and the added-node grant rule applied to replacing nodes
(the stricter mutant that survived 6J-6); in `sumi-supervise`, no authority
falling back to the supervisor's identity, the identity ignored, a group
added; in `sumi-accounts`, either parser's refusal gone, or the passwd
check on the uid alone; in `rescued`, root or any gid passing the start
check, `USER=root`; the 6J-6 notice; xtask's gid check gone; the rescue uid
a person's (1000) or root's (0), its gid `admin`'s (10); `rescue.conf`
without `identity = rescue`. None survives. Not mutated (Sumi-only code, no
host test): `start_child`'s early return without the authority, and
`rescued`'s `own_stamp` and start check (`main.rs`). Guest-only, untested:
that the kernel stamps `rescued` and its programs with uid and gid 90, that
`/tmp` (`1777`) takes their files, and that the rescue `kurafsd` shows them
only files open to everyone.

6J-7 the recovery menu (owner rulings Q2 and Q3 of 2026-12-19, and
ruling 20 of 2026-12-19, under which it reads only what is open to
everyone; Q12's rescue action not built; recovery contract "Menu and
confirmation"; invariant K-R5, K-R2's read-only confinement exception and
6J-7 note). **The program** (`user-std/rescue`) replaces the
placeholder: `sumi_rescue::Menu` for the cause and access `rescued` passes,
on an established installation (`install`: nothing records a validated
fresh one before 6M; unseen ruling 6), drawn in raw mode with the cause,
the access and, when the pool may be read, the public pool state. Up,
down, Enter and Escape move through every action; a disabled one shows its
reason while focused. **The model** (`sumi-rescue`): rescan, diagnostic
history, restart and shut down now say "Not available in this version."
(no route in rescue; unseen ruling 5), so only the shell is always enabled;
`Effect::Preview` and `preview_gate` let Enter on the disabled rewind show
the read-only preview when the pool can be read and the switch allows it
(unseen rulings 4 and 19);
`Confirm::new` builds no rewind confirmation and `Confirm::rewind` takes
only a code of the engine's form, so 6L-5 must use
`RewindToken::confirmation` (6L-4 ruling 5; unseen ruling 8), as
`Effect::Confirm` and `Effect::Preview` now say. **The recovery read**
(review rounds 1 and 2; unseen ruling 19): the administrator's report, a
check and the rewind list and preview stay behind one switch,
`sumi_rescue::ADMIN_READS`, off pending the owner; Inspect health, Check
for damage and Rewind are disabled with "Needs a recovery-read permission
that is not built yet." (after any safety reason), `kurafsd rescue`
refuses all three, and `kura` in rescue runs only `status`. **Jobs** run on worker threads, each on its own connection to
the first tree node below `/pool`, with ids that drop late answers: the
pool line (`Health` alone) and, with the switch on, the rewind list and
preview (one question at a time, a list once read shown again: unseen
ruling 20), Inspect (the administrator's report, counts only) and Check
(start, poll with the token, progress, Escape cancels and the closed
connection ends the check, which `kurafsd` attaches to the starting
connection at once). **`kurafsd rescue`** answers, on a tree connection
and before the read-only confinement, `kura::MANAGE` (`Fs::inspect_read_only`:
a read-only mount only, no approval, `Health` alone while the switch is
off, `PoolStatus` and `Check` only with it, every other operation
`ACCESS_DENIED`; unseen rulings 2, 9, 10 and 19) and the new
`kura::rescue::RewindAsk` (0x112A, list or one root; answered by
`rewind_view` from `rewind_targets` and `preview_rewind` on a second
handle to the same `ReadOnlyDisk`, which now shares one device and one
refusal count; only with the switch; unseen rulings 3, 11, 12 and 17); a
request with a handle is `BAD_MESSAGE`, either request finds heap room
first, and `GetStatus` stays on the storage connection.
**`rescued`** writes `MENU_RESET` when a menu session ends, since a panic
aborts before the menu puts the console back (unseen ruling 22).
**`kura` in rescue**: with no `/home`, it asks the first rescue tree node
and runs only `status` (unseen ruling 7), which closes K-R4's gap on
`kura` for the public state. **Stopped short: the trial-system action**
(Q12's "plus a rescue action", 6L-3's "rescue interface"). It is the
first rescue write, and it needs a writable `Pool`: `choose_trial` and
`discard_trial` refuse a read-only one. The rescue `kurafsd` holds
`/dev/blk0` without `WRITE` (`sumi-blk` admits a writer only alone, so the
read-only pool and every tree connection would have to close first), its
disk refuses every write, and a writable `Pool::open` writes more than the
record (a stale install-record copy, due extents released and flushed, the
ledger confirmed, bad copies repaired) and must be preceded by the purge
interlock, which K-R2 forbids; the confirmation's `Target` also has no
source for the device identity and media generation yet. All three of
K-R2's refusals would have to be lifted, or the engine given a
record-only write path: more than a narrow amendment, so it is not built,
and K-R2's rule is unchanged; its confinement gained only the read-only
exception for the menu's answers (unseen ruling 1). **Not met, recorded
as K-R5 gaps:** "The menu runs diagnosis first" and "last verified
information when available" (both wait for the recovery read), the
device line, the capacity a rewind preview should show, and "End recovery
by rebooting" from the menu (only the machine's power ends rescue).
Tests: `sumi-rescue` (54; new `the_rewind_previews_when_the_pool_reads_and_never_runs`,
`rewind_takes_the_previews_code`, `inspect_and_check_wait_for_the_recovery_read`,
`the_administrators_reads_wait_for_the_owner`, others amended), `rescue`
(11, new), `rescued` `gate::tests` (amended for the reset), `kurafsd`
`rescue::tests::the_menu_inspects_without_writing` and `rewind_view::tests`
(4) and `with_the_admin_reads_the_menu_reports_checks_and_previews`,
`sumi-kurafs-serve` `maintenance::tests::rescue` (5), `sumi-proto`
`kura::tests::rescue::rewind` (3), `tools` `kura`
`the_recovery_console_runs_only_the_public_status`. Commands:
`cargo test --no-fail-fast -p sumi-rescue -p sumi-proto -p sumi-kurafs-serve -p sumi-kurafs`
(the four known `sumi-kurafs` failures and the one known
`sumi-kurafs-serve` failure only),
`cargo test --manifest-path user-std/Cargo.toml -p kurafsd -p rescue -p rescued -p tools`,
clippy and rustfmt on the changed files, and the guest `cargo check` of
`rescue`, `kurafsd`, `tools` and `rescued`. 33 mutants in the first round, all killed (two only after
their tests were tightened: a stopped check's late answer reaching the
next check's page, and a poll answering another token, which the fake
first refused for an empty text): in `sumi-rescue`, the writers' version
reason dropped, the no-route actions enabled, `preview_gate` always open,
the preview ignoring it, any disabled action previewing, the old rewind
phrase, a rewind confirmation without a pool, in lowercase or of any shape;
in `sumi-kurafs-serve`, the inspection on any mount, other operations
answered, a stale revision answered, a fixed token; in `kurafsd`, a handle
accepted, the rewind or the status not answered on tree connections, a
closed connection keeping its check, the read-only disk passing writes, the
preview carrying the code, every root eligible, refusal reasons dropped; in
the menu, the notice exiting 0, the pool asked without reads, Escape not
cancelling, stale updates applied, a refused root previewing, a lone Escape
lost, the pool line from any job, cancel ignored, any token accepted, a
busy start polled; in `kura`, every command or `scrub` allowed in rescue.
(Since review round 1, "the status not answered on tree connections" no
longer applies: `GetStatus` moved to the storage connection only.) 25
mutants in review round 1, all killed (two only after their tests were
tightened: a refusal answered under another ordinal, which the decoders
alone would have taken as this question's, and another job's late answer
ending the outstanding rewind question): the switch turned on (the pinning
test), the recovery read dropped from the gate or put before the safety
reason; in `sumi-kurafs-serve`, the switch ignored, `Health` refused, a
check not attached to its connection at its start; `kurafsd` bypassing the
switch; in the menu, the header showing a wrong answer or dropping the
writes note, the reply's ordinal not checked, a second rewind question
asked, the outstanding one not adopted, the list read again or not kept,
an answered question kept or any id ending it, the still-asking note not
shown, the byte after an Escape lost, the Escape itself lost, an Escape
inside a sequence not restarting it, a narrow console drawn; in `rescued`,
no reset after the menu or one after the shell; in `kura`, the switch
bypassed or `status` refused. 11 mutants in review round 2, all killed:
the rewind's recovery-read reason dropped from the gate, `preview_gate`
without the switch (caught by `sumi-rescue` and by the menu program's
tests), `kurafsd`'s rewind gate dropped or always refusing, the seam read
as on, `kura::MANAGE` ignoring the seam, a closed connection keeping its
check (now caught at the `kurafsd` level), a preview's answer kept as the
list, the rewind view's singular dropped, `kura`'s refusal text naming
`--details` while the switch is off. Not mutated: `menu_request`'s
`heap_room()` probe (the host's heap always has room; `conn.rs`'s probes
are untested alike).
Equivalent, not run: the menu's arm for `Effect::Run` of an action without
a route and for `Effect::Confirm`, which no access reaches (the model
enables no writer). No guest run: the
raw-mode loop, the workers' connections, `kura`'s rescue route and
`conn::Rescue`'s caller glue compile for the guest only.

### Owner rulings 2026-12-19 (6J–6M questions)

"Use the defaults for anything not answered." Answers, with the default
where the owner did not rule:

1. Run-disk `sys` refresh. **Ruled:** `run` refreshes `sys` automatically,
   x86 like ARM, safely (built in 6J-1).
2. Names `sumi-rescue`, `rescue`, `rescued`: yes (default).
3. Later actions (export, rewind, reinstall) shown disabled with a
   reason: yes (default).
4. Shift window 1.5 s from keyboard attach, Normal if no keyboard within
   3 s: default.
5. Automatic fallback triggers. **Ruled:** a read-only pool boots normally
   with the warning, with no rescue fallback. Other triggers by default:
   NoPool, Stopped, no or invalid second stage, account storage given up.
   Degraded boots normally (default).
6. Late-failure teardown in place if kurafsd exits within stop_wait and
   the driver confirms drain, else a "restart holding Shift" screen:
   default.
7. Fude in the boot module plus ramfsd for /tmp: yes (default).
8. One export disk (blk1), rescue only: default.
9. FAT32: own writer, dev-only oracle, external fsck in lane X: default.
10. Install record. **Ruled:** a feature bit; existing dev pools are
    refused and recreated by the owner, never by tools on their own.
11. Trial: separate sealed system volumes plus a default pointer in the
    install record: default.
12. Promotion: online `kura system keep` under `kura.maintenance`
    approval plus a rescue action; "startup succeeded" is not detected:
    default.
13. Rewind to roots older than provisioning completion: refuse: default.
14. Media trust anchor: digest pinned in the boot module, signatures in
    10b: default.
15. Media format: a Kura pool on blk1 with volume `install`: default.
16. Reinstall scope: sealed system content only; the ESP stays with
    xtask: default.

Later the same day the owner ruled on three more points:

17. 6L-2's ten choices (K-L2, "Owner rulings 2026-12-19 (6L-2)"). **Ruled:**
    1–9 stand as the implementer made them; 10 is stricter: a pool whose
    installation record names no default system is not served
    (`SystemError::NoDefault`), never `sys` by name, at any root, and must
    be recreated, as Q10's pools are.
18. FAT volumes repaired by `fsck_msdos`. **Ruled:** recovery does not open
    or trust a FAT volume whose FAT copies disagree; the way out is to
    re-export. `open_trusting_first_fat` stays a test and tool path that
    recovery must not use, and 6K-5's admission refuses such volumes (K-E1).
19. The 6J-5 boot wait. **Ruled:** accepted: a 40 s worst case when `dispd`
    fails to answer the Shift ask, and about 1.5 s with a keyboard, about
    3 s without, on every normal boot (K-R3, recorded by the 6J-5
    follow-up).

After 6J-6 was built the owner ruled on the console's identity. The
coordinating session put a recommendation to the owner, and the owner
answered "Agree with your recommendations" (2026-12-19); the ruling is that
recommendation:

20. The recovery console. **Ruled:** "Rescue console: run it as its own
    unprivileged account, not as root. It must have no special rights and
    no root bypass, so 'no password' exposes only files open to everyone.
    Treat this as a new follow-up step, at the tier the diff calls for,
    before the Stage 6 merge. Update the banner so it no longer lists root's
    home or files once this lands. Passwordless access to private files
    stays a later step with its own narrow recovery-read permission." Built
    as 6J-6b.

### Rulings the owner has not yet seen (6J-5)

Made while building 6J-5; each is in the code and the tests, and each can
change:

1. **Which report sets the menu's access** when the normal start and
   rescue disagree: the stricter (`Access::stricter`), as the 6J-4b
   reviewer recommended; a pool one report saw and the other did not is
   Uncertain, never formattable. With Shift held only rescue reported.
2. **The rescue stage's form**: a file of its own,
   `/boot/etc/rescue.conf`, in the normal ramdisk only; same-name nodes
   replace first-stage nodes, which must be `init`'s last direct
   children; services only, no `storage =`, programs below `/boot`; the
   tree's nodes below `/pool`. Without a rescue stage (the test images)
   `init` asks nothing and starts as before.
3. **No Shift answer within 40 s counts as not held**, and no storage
   report within 30 s as a failed storage service (rescue). A missing or
   unreadable answer never guesses Held. **The Shift wait was accepted by
   the owner 2026-12-19**, with its normal-boot cost (about 1.5 s with a
   keyboard, 3 s without, up to 40 s when `dispd` never answers); the
   storage report's 30 s, as ruling 8 changed it, is still pending. 6J-5b: the 30 s
   bounds the first answer only; each `Pending` renews it while `kurafsd`
   is alive (ruling 8), and a service that is not running ends its ask at
   once.
4. **"Account storage given up"** is the supervisor giving up on the
   second stage's `storage = own` service that publishes `/svc/accounts`
   (its `max_restarts` spent), not one crash.
5. **Drain confirmation** is an open of `/dev/blk0` without `WRITE`
   admitted within 2 s, given `sumi-blk`'s new rule (one writer alone, or
   readers; a closing writer with requests in flight still counts); no
   `/dev/blk0` node at all (`NOT_FOUND`) also counts as drained. 6J-5b:
   `UNAVAILABLE` (the driver restarting) is busy, probed again until the
   deadline, never drained.
6. **Exclusivity holds in every boot**, not only rescue: a writer is
   refused (`BUSY`) while any client is open, and a reader while a writer
   is. `selftest`'s write test retries `BUSY`; since 6J-5b so do
   `devdemo`'s opens and `selftest`'s `/dev/blk0` reader opens (5 s), which
   meet a writer that is open or still draining in the services boot.
7. **The "restart holding Shift" screen** is a log line for now
   (`boot: restart holding Shift to open the recovery menu (<why>)`), shown
   by the log screen; `init` starts nothing more.

Made in the 6J-5b fix wave, also unseen:

8. **No total bound on the storage wait while `kurafsd` answers
   `Pending`**: each `Pending` renews 30 s, for as long as `kurafsd` is
   alive; a long guarded purge resume must finish rather than be cut at
   the same point every boot.
9. **A second stage the storage service did not serve** (`IO`, a timeout,
   a closed peer, or `UNAVAILABLE` once `kurafsd` is gone) is
   ServiceFailed, not NoSystem; `UNAVAILABLE` while `kurafsd` still runs
   is NoSystem (a pool that serves no system, since 6L-2b one whose
   selected system is missing or unusable: `kurafsd` refuses the `/sys`
   publish at the end of its start, so the mount is dead; after the
   30 s second-stage wait; a pool whose record names no default is
   stopped at the report instead, 6L-2b ruling 7); `ACCESS_DENIED` and any other refusal is
   BadSystemConfig.
10. **A `dispd` that is not running counts as Shift not held at once**,
    and a `kurafsd` that is not running as a failed storage service at
    once; neither is restarted during the asks.
11. **While `kurafsd` starts**, on every start (the first and each
    restart: `restart = always`, and the Kura image restarts it on purpose,
    R62), only `StartupState` is answered (`Pending`); everything else
    waits, as before 6J-5b: the published nodes are held (not watched, so
    every open below them waits in their channel, a `std` open of a file
    included), and a storage connection's other requests are held in
    order, at most 32 in all (`HELD_MAX`; past that `UNAVAILABLE`, which a
    start's storage step asks again every 50 ms within its 10 s,
    `sumi_supervise::storage_again`). When the start ends, the connections
    go to the next handler, then the held requests in order, then the
    nodes are watched again. Opens below the storage node or a storage
    connection, and requests on the storage node, answer `UNAVAILABLE`
    (only `init` can send them, C2). A `STOP` waits for the start to end.
12. **The rescue stage adds nothing yet**: a node that replaces nothing is
    refused unless `RESCUE_ADDED` names it (empty until 6J-6), and the
    rescue `kurafsd` takes no code authority.
13. **The teardown's `STOP` reason is `ACTION_REBOOT`**: the wire has no
    "switching to rescue", and no stopped service reads the reason.

### Rulings the owner has not yet seen (6J-6)

Defaults built; each can change without touching the disk format.

1. **The cause and access reach `rescued` from `init`**, on a bootstrap
   channel per start (`RescueBoot`, then closed), not from the rescue
   `kurafsd`'s status: the cause is `init`'s decision (Asked,
   BadSystemConfig, a stricter access after a fallback), which `kurafsd`
   does not know, and `rescued` then needs no storage connection. It
   took one change in `user/init/src/main.rs`, three lines and a comment
   (restarts).
2. **No password at the recovery console.** The contract gives physical
   console access "passwordless access to all safely readable volumes" and
   asks for an explanation before browsing; the banner says
   `CONSOLE_ACCESS` before Enter does anything. Accounts may be what is
   broken, and `accountd` is not a rescue node, so a local admin password
   could not be checked without trusting the pool under inspection. Nothing
   in rescue writes the disk (K-R2), so the console gets reads only. If the
   owner wants a gate, the safe one is a recovery passphrase pinned in the
   boot module (like K-R1's pin), not an account password; not built.
   What "reads" covers today is less than the contract's (6J-6 fix wave,
   ruling 13): `CONSOLE_ACCESS` now says so.
3. **No word from `init`, no menu**: while `rescued` waits for the report,
   or when the channel closed without one, Enter starts the shell with no
   part of the pool in its view; the menu never runs without a cause, since
   every gate needs one.
4. **The menu asks for the shell by exiting `MENU_EXIT_SHELL` (10)**, and
   the console's next handover starts it: the menu held the console's
   handles, and `rescued` keeps no copy of them.
5. **The shell's view passes the menu's Browse gate**: `/boot`, `/tmp`, the
   clock, and `/pool/<node>` only when browsing is allowed (a cause that
   stops the disk, or Stopped, Unknown, Uncertain, NoPool, Unavailable, reads
   nothing). `PATH` is `/boot/bin` alone; there is no `EDITOR` (kibi is not
   in the boot module).
6. **No code authority anywhere in rescue**, `ramfsd` included: nothing
   written to `/tmp` becomes code, so only the boot module's programs run.
7. **Nodes the rescue stage adds take `job` alone** (`rescued`); `ramfsd`
   and `console1` take nothing. Only `rescued` publishes `/admin/login`.
8. **One console, `console1`**, a direct child of `init` (on a normal start
   the consoles are the second stage's `consoles` group). More consoles are
   one node each.
9. **Sessions run as `rescued` itself**, with no identity authority. In
   6J-6 that was root (uid 0, the system account `init`'s children run
   as); **superseded by 6J-6b** (owner ruling 20): `rescued`, and so every
   session, runs as the recovery console's own unprivileged identity
   (uid and gid 90, `USER=rescue`), so the file system's owner/group/mode
   checks (N10's exception), which the rescue `kurafsd` applies as for
   anyone, give the console files open to everyone and no more of root's
   than anyone's (ruling 13).
10. **`rescued` answers `RETICKET` with `OK`** and sets no screen mark: the
    marks connection is `logind`'s, and rescue has none.
11. **The placeholder menu** prints the whole menu, each disabled action
    with its reason, and asks for the shell; 6J-7 replaces it with the
    interactive menu at the same path and arguments.
12. **The banner shows no device, pool identity or last verified state
    yet** (the contract's "Show cause, device, pool, access mode"): only
    `init`'s cause and access reach `rescued`. 6J-7's menu asks the rescue
    storage service for them. *6J-7:* it deliberately does not; it shows
    the public pool state alone, pending the owner (6J-7 unseen ruling 19).
13. **The contract's passwordless read of private files and service
    storage is not built** (6J-6 fix waves; since 6J-6b the owner's ruling
    20 makes it a later step). Since 6J-6b the console reads as its own
    unprivileged identity under each file's owner and mode, so only files
    open to everyone can be read; home folders (each its owner's, `0700`),
    private files and service data cannot, and no service volume is
    served. Building the read needs a narrow recovery-read permission held
    by the rescue storage service's console connection, never a uid-0
    bypass (no root gates); a separate increment. `CONSOLE_ACCESS` (the
    menu's Browse and Shell notice, and the banner, which shows it whenever
    the access after the menu's hold allows reads, `screen::reads`, not
    when the pool is actually read: K-R4's gap) says what is served now:
    anyone at the console can read, without a password, only files open to
    everyone, and home folders, private files and service data cannot be
    read here.
14. **`rescued`'s start waits for `/boot` alone** (6J-6 fix wave): a new
    service key, `ns_optional`, names paths of `ns` a start may go on
    without. The keep wait still waits up to its 5 s for them; past it
    the start drops those still unbound (logged as `<node>: <path> not
    bound after 5 s, started without it`) instead of failing, and a
    required one still fails it. `rescue_stage` requires every keep of
    `rescued` but `/boot` in it, so the console appears when the rescue
    `kurafsd` or `ramfsd` never binds. Its view then lacks what was
    missing until `rescued` restarts. Since the second fix wave the key
    is the rescue stage's alone (every other check refuses it) and never
    names `/boot`, so no normal start can go on without a keep.
15. **The rescue `ramfsd` runs with `args = frames 16384`**, its `frames`
    (ruling T6-NC1); without it the cap was the whole 65 536 and a full
    `/tmp` could exhaust its job. Every `ramfsd` node of every shipped and
    test configuration is now checked for it.
16. **The banner says "Nothing on the disk is read now."** in place of
    `CONSOLE_ACCESS` whenever the program Enter starts gets no part of the
    pool (the cause not known yet or lost, a cause that stops the disk, an
    access that reads nothing), judged by the same access test as the
    view's pool (second fix wave). It does not look at which `/pool`
    paths the view holds: a `rescued` started past the keep wait without
    them still shows the notice when told a readable access (K-R4 gap).
17. **`ns_optional` is the rescue stage's alone and never names `/boot`**
    (second fix wave): a normal start keeps failing on any unbound keep,
    as before 6J-6.

### Rulings the owner has not yet seen (6J-6b)

The owner's ruling (20 above) is built as given. These choices are the
implementer's; each can change without touching the disk format.

1. **The number is 90, uid and gid alike.** It is a system uid (below
   1000), which `accountd` never gives a new user, and neither `kurafsd`
   nor `ramfsd` makes it a home. It is below 100, where xtask starts
   numbering extra groups, and is neither root's 0 nor `admin`'s 10. No
   shipped or test accounts file uses it (the owner's local one neither).
   `nobody` (65534) was not reused: `ramfsd` gives it to requests with no
   stamp, and the console's files in `/tmp` should be its own.
2. **No accounts file lists it.** The name `rescue` appears only in
   `USER` and `LOGNAME`. Tools that name owners from `etc/passwd` show the
   number.
3. **The accounts parsers refuse the number** (a user's uid or primary gid,
   a group's gid). A hand-made record that uses it no longer loads:
   `accountd` refuses it, and xtask stops the build. Otherwise an account
   holding 90 would open its files to anyone at the console.
4. **`init` spawns `rescued` as the identity itself; `rescued` gets no
   authority.** Considered: a kernel authority limited to one identity
   (a `SPAWN_AS` grant for uid 90 alone), handed to `rescued`. Not built:
   it would give `rescued` a power it does not need and change the kernel.
   Linux does the first part the same way: PID 1 (systemd `User=`,
   `DynamicUser=`) drops to a dedicated user before exec and keeps
   capabilities narrow. Fuchsia and seL4 pass no ambient authority: a
   child gets what its parent routes to it. Here the parent, `init`, routes
   nothing, and the identity is fixed in the configuration by name, never
   by number (`identity = rescue`, one value).
5. **No authority, no start.** A node with `identity` whose supervisor holds
   no identity authority fails its start at the step `identity` (access
   denied) before its job, view or program is made, and is never started
   as its supervisor. Only `init`
   holds the authority, and `rescue_stage` keeps the key to `rescued`.
6. **`rescued` checks itself and fails closed.** At start it reads its own
   stamp (a message to itself). If that is not uid and gid 90, it logs the
   uid and gid and exits with code 4 before it serves `/admin/login`. A
   misbuilt start then shows no console (the supervisor restarts it, then
   gives up) instead of a console running as root.
7. **`rescued`'s view holds nothing of `/admin`**: its programs reach the
   login node only through the session its publish took.
8. **A node with `identity` takes `job` alone**, even one that replaces a
   first-stage node, so no authority sits beside the identity.
9. **The placeholder `rescue` always builds its menu with
   `Install::Established`** (`user-std/rescue/src/lib.rs`), so it never
   offers "Create the first administrator" (provisioning). The cause and
   access reach it, the installation state does not. 6J-7's menu must ask
   for it. *6J-7:* nothing records it before 6M, so the menu is still for
   an established installation (6J-7 unseen ruling 6). *Since 6M-3a* the
   installation record carries the fresh flag, but the rescue stage does
   not read it: the first administrator is made at the normal start (6M-3
   choice 7).
10. **`/tmp` stays root's, mode `1777`.** Files the console writes there
    are the rescue identity's. Every session has that identity, so with
    more than one console they could read and remove each other's files.
    The sticky bit protects only across owners. There is one console
    today.
11. **The notice drops "yet".** It says what is served now, and it will
    change when the private-file read and its permission are built, so it
    makes no promise about that step.

### Rulings the owner has not yet seen (6J-7)

Made while building 6J-7 and its first review round; each is in the code
and the tests, and each can change. The owner's own rulings used are Q2,
Q3 and Q12 (2026-12-19), ruling 20 of 2026-12-19 (the console as its own
unprivileged account: "'no password' exposes only files open to
everyone") and the 6I alert audience ("Admins only"), and 6L-4's rulings,
which are themselves unseen.

1. **The trial-system action is not built** (Q12's rescue action). It
   needs a writable pool, and rescue opens none (K-R2); see the 6J-7
   paragraph. Choices for the owner: (a) a rescue write session: close the
   read-only pool and every tree connection, reopen `/dev/blk0` with
   `WRITE` alone, run the purge interlock, open writably, keep or discard,
   then reopen read-only, with K-R2 amended for exactly that window;
   (b) a new engine call that writes only the installation record's copies
   below a read-only mount, through a disk that admits writes to those
   extents alone; (c) none: `kura system keep` and `discard` online (6L-3)
   and a failed trial's automatic fallback (6L-2b) are enough. **(c)
   reverses Q12's "plus a rescue action"**: the owner would have to change
   Q12 to take it. Recommended to the owner (by the coordinating session):
   (a), built with 6L-5, whose rewind needs the same writable window. The
   menu shows the action disabled with the access's reason, else "Not
   available in this version."
2. **The menu's transport is the rescue pool's tree connections, with no
   approval.** Rescue has no `privd`. Two requests, both read-only and
   answered only on a read-only mount: `kura::MANAGE` (the public state;
   the administrator's report and a check only with the recovery read,
   ruling 19) and `RewindAsk` (only with the recovery read, ruling 19). `GetStatus` (the pool's UUID and commit)
   stays the storage connection's, for `rescued`, not the console's
   programs. Considered: a separate rescue node (more namespace and
   configuration rules for the same answers).
3. **A new wire request, `kura::rescue::RewindAsk` (0x112A),** although
   6L-4 ruling 1 said "no wire": the menu is a separate unprivileged
   process with no disk, so it cannot call the engine directly; only the
   rescue `kurafsd` holds the disk. It is answered only by `kurafsd rescue`,
   never online, and carries no confirmation.
4. **The preview is shown whenever the pool can be read**, ReadOnly and
   Degraded included (the browse gate), while the rewind itself stays
   disabled: 6L-4 ruling 10 is read as forbidding the offer of the action,
   not the information. *Review round 2:* the preview is shown only with
   the recovery read (ruling 19), since it names the pool, the homes that
   change and integrity findings; with it, this ruling applies.
5. **Rescan, diagnostic history, restart and shut down are disabled**
   ("Not available in this version."), changing `sumi-rescue`'s "always
   reachable" for them: rescue has no route for any (a rescan is a new
   storage report only `init` asks for; no history record exists; the power
   node is `init`'s, held only by `privd`). The shell stays always enabled.
   The boot module's shell has no power tool either, so only the machine's
   power ends rescue, short of the contract's "End recovery by rebooting"
   (a K-R5 gap).
6. **The installation state is always "established"** (`install`). 6J-6b
   ruling 9 said the menu must ask for it; nothing records a validated
   fresh installation before 6M (`provisioned` is unset on every xtask
   pool, so it cannot mean fresh), and guessing fresh would offer
   provisioning on an existing system. *Since 6M-3a* the record carries
   the fresh flag (K-L1, "Fresh"); the rescue stage still does not read
   it, as the first administrator is made at the normal start (6M-3
   choice 7).
7. **`kura` in rescue runs only `status`** (the public state), found by
   the absence of `/home` and the first rescue tree node that opens;
   `status --details` and `check` only with the recovery read (ruling 19);
   every other command prints that only `status` works and sends nothing.
8. **The rewind confirmation is the engine's code only**: `Confirm::new`
   returns none for a rewind and `Confirm::rewind` takes a phrase of the
   engine's form on a target with a pool. The code never crosses the wire
   in 6J-7; 6L-5 must keep the preview's token in `kurafsd` (or send it)
   and compare it there.
9. **A console check is built but switched off** (ruling 19). Online,
   `kura check` needs `kura.maintenance`, and its result is damage
   information, which the 6I ruling gives administrators only. With the
   switch on it would need no approval: it reads only, reports counts,
   runs one at a time, is attached at its start to the connection that
   started it and ends when the connection that last polled it closes,
   and only the process that started it may poll it.
10. **The administrator's report is built but switched off** (ruling 19):
    it holds counts only, never a name, but online it needs
    `kura.maintenance`, and ruling 20 lets the passwordless console read
    only what is open to everyone. The header shows the public state
    (`Health`) alone, no UUID or commit.
11. **`kurafsd` formats the rewind text** (English, one line per state,
    starting `  commit `) beside the structured roots; the menu matches
    lines to roots by that prefix and makes its own when they do not match.
    At most 80 roots and 16 KiB of text, cut at a line end with "(more not
    shown)". A refusal is text, not a status.
12. **Times are shown in UTC** (`2026-12-20 09:05 UTC`; "time unknown" for
    zero): rescue reads no time zone.
13. **No device line**: the header shows the public pool state but no
    device, which has no identity source yet.
14. **The menu repeats `CONSOLE_ACCESS` before the shell and Browse**, and
    Browse is the shell (files are below `/pool`), although `rescued`'s
    banner showed the notice already. Reasons: the contract says to explain
    the passwordless read "before browsing", and the banner may have
    scrolled away or been read long before; and browsing in the shell keeps
    one gate for both (the contract's "identical gates") instead of a second
    file browser with its own rules.
15. **Escape on the top menu does nothing**: the session ends through the
    shell or when the console goes; without a terminal the program exits as
    the placeholder did.
16. **One worker and one connection per job**, the pool line's included;
    job ids drop late answers; Escape on a running check sets its cancel
    flag. Rewind questions are limited to one at a time (ruling 20).
17. **`ReadOnlyDisk` is shareable** (one device behind a lock, one refusal
    count for every clone), and the engine's `Partition` gains `Clone`, so
    the rewind view and a check read beside the open pool.
18. **The report's ages use a fresh wall mark per request** in rescue (a
    time from 2000 on is valid; rescue keeps no durable floor).
19. **The console reads only the public pool state, pending the owner**
    (review rounds 1 and 2). Reasons: owner ruling 20 ("'no password'
    exposes only files open to everyone"; passwordless private reads wait
    for "a narrow recovery-read permission") and the 6I audience ruling
    (damage details to administrators only). One switch,
    `sumi_rescue::ADMIN_READS`, off, covers:
    - Inspect health: the administrator's report (`PoolStatus`), counts
      only;
    - Check for damage: a check's progress and result (`Check`);
    - the rewind list and preview (`RewindAsk`), which would show the pool's
      UUID, the head's and each target's commit, time and root digest, every
      reason a state is refused, the trial's system UUIDs, the names of the
      home folders that change, each changed volume with its change count
      (homes included), whether account records change, the snapshots lost
      and restored, and the maintenance records that go back, integrity
      findings among them.
    It drives the menu's gates (Inspect, Check and Rewind disabled with
    "Needs a recovery-read permission that is not built yet.", after any
    safety reason; `preview_gate` refuses the preview with it),
    `Fs::inspect_read_only` (`PoolStatus` and `Check` `ACCESS_DENIED`),
    `kurafsd rescue`'s `RewindAsk` (`ACCESS_DENIED`) and `kura`'s rescue
    route (`status` only). An owner "yes" is that line, its pinning test
    (`the_administrators_reads_wait_for_the_owner`) and `kura`'s
    `RESCUE_ONLY` text (pinned too). The code behind the switch stays and
    stays tested at its layer (serve with `admin_reads`, `kurafsd` through
    `Served`'s test seam, the menu's screens opened directly).
    Consequences, K-R5 gaps: the contract's "The menu runs diagnosis
    first" and "last verified information when available" are not met, and
    no rewind information reaches the console.
20. **One rewind question at a time, and the list kept.** Coming back to
    the rewind while its list is asked adopts that job; a list once read
    is shown again without asking (the rescue pool is read-only, so it
    cannot change); a preview asked while another is still answered asks
    nothing and says "Still answering the last question. Try again in a
    moment." A failed list is asked again. Considered: cancelling the
    outstanding question (the engine's preview has no cancel).
21. **An Escape followed at once by a byte that starts no sequence** (another
    Escape, Enter, a letter) counts as Escape, and the byte is read afresh;
    an Escape inside a sequence cuts it and starts its own. Reasons: no
    terminal sequence the menu reads has those bytes after Escape, so the
    person pressed Escape and then another key (fast typing or a paste),
    and dropping either key would act on fewer keys than were pressed; an
    Escape mid-sequence means the sequence was cut, and the new Escape is a
    key of its own.
22. **`rescued` puts the console back after a menu session**
    (`MENU_RESET`: normal colors, the cursor shown, the main screen), whatever
    ended it, since `panic = "abort"` skips the menu's own guard. Not after
    a shell, which draws no alternate screen. The terminal's modes are not
    reset by `rescued` (it has no call for them; the console's next session
    sets its own).
23. **A console narrower than 20 columns** shows "Widen the console to 20
    columns." instead of a menu cut beyond reading (the group column and the
    mark need about 12).
24. **No `is_failed` refusal before a rescue check**: online `kura check`
    refuses a failed pool, but only a write fails a pool (`Pool::commit`,
    `settled`) and a read-only pool refuses every write first, so the guard
    could not be reached or tested.

## 6K · File recovery and export · R04

- [ ] Implement scoped destination access in recovery only. Reject aliases
  and device swaps. Exercise KuraFS preservation and FAT32 name collisions,
  size limits, metadata loss, full media and failed final flush.
- [ ] Verify exported contents independently. Test partial artifact and
  damage report pairing, interrupted copies, bulk continuation and failure
  to write the report. Compare source bytes before and after export.

Steps: 6K-1 blk1 in rescue (Q8: one export disk, blk1, rescue only), 6K-2
salvage read, 6K-3 FAT writer, 6K-4 export engine, 6K-4b KuraFS export
destination, 6K-5 destination admission and sessions in kurafsd, 6K-6
`kura copy-out` and the menu.
6K-1 and 6K-5 will have to amend K-R2 (rescue "never writes" becomes "never
writes blk0"), K-R3 and `rescue.conf` (blk1's driver and a writable export
session); 6K-5's admission must also say how installation media (Q15, also
blk1) is told apart from an export disk.

6K-2 salvage read (recovery spec "Export and partial recovery"; K-I1;
numbered after the planned 6K-1, a second block device for the rescue
stage, not yet built; the Phase 10 design's "more than one disk needs
`devd` to drive a second virtio-blk device"):
`Pool::read_salvage` and its snapshot twin `Pool::snapshot_read_salvage`
(`data/salvage.rs`) fill the buffer and answer a `Salvage` for the range
read: `len`, and sorted, merged `verified`, `unreadable` and `holes` byte
ranges that together cover exactly the bytes read, plus each
`DamagedUnit` whole (its extent's file range, `whole_extent` when one
checksum covers more than one block, and `Checksum`, `Unreadable` or
`Decode`). Data damage never fails the call: a bad copy falls back to its
twin; with no good copy the extent's bytes in the read are unreadable and read
as zeros, and its damaged unit is the whole extent (a bad BIG extent is
reported as all 128 KiB, even past the read); an item that
does not decode marks every byte it could map (to the next item, at most a
window where a BIG extent could start, else to the end of its block), and overlapping
extents mark the later one. Holes (sparse ranges, bytes past an inline
item) stay holes; inline data and dirty pages count as verified. Errors
stay as `read` answers them: `Failed` (live reads only, as `snapshot_read`
checks none), `NotFound`, `IsDir`, `Invalid`, a stale reader, damage to the
inode or the tree nodes holding the file's items, and a lost device
(`Disk(Gone)`, the twin not tried, as a check does). A disk error on every
copy of one extent is local damage (`Unreadable`), where `read` fails with
the disk's error. No repair, no evidence, no write: blocks go through
`Store::salvage` (`store/salvage.rs`), which has no side effects, and the
metadata lookups run under `Pool::hold_quiet` (`integrity/read_only.rs`,
the guard `Pool::integrity` and `file_evidence` already used, moved there),
the store held read-only and not observing, both switches restored on
every return. A metadata node read under the hold stays cached, so its bad
copy is queued only once the node leaves the cache and an ordinary read
meets it, or a scrub finds it. Tests: engine `tests::salvage` (14 tests,
twin fallback, whole-extent marks, mixed extents, inline and dirty data,
holes, end of file, snapshot reader, read-only mount, a writable pool's
disk attempts, the error classes (symlink, stale reader, both metadata
copies bad), bad items, the switches restored on success and error on a
writable pool, a read-only pool without the opt-in and an observing
mount, offsets near the top of the range); 20 mutants (a queued repair, per-block
marks, holes as damage, recorded evidence, no read-only hold, a lost
device as damage, no stopped-pool check, inline as a hole, unzeroed
damage, a live view for the snapshot twin, dirty pages ignored, the
whole-extent flag, units before the read, overlap accepted, no twin
fallback, swapped switches on restore, no restore after an error, no
restore at all, two unsaturated bounds) all fail it. An inline item over
`INLINE_MAX` cannot be built: no node that decodes holds a value over
`VALUE_MAX`, which equals it, so that branch stays defensive, as in
`read`. The export itself, its `.partial` artifact and
`.damage.txt` report are still to come.

6K-3 FAT32 writer (owner ruling Q9 of 2026-12-19: our own writer, a dev-only
oracle, external fsck in lane X; K-E1): `crates/sumi-fat`, `no_std` + `alloc`
over its own `Device` trait (the shape of `sumi_kurafs::disk::Disk`), writes
into a FAT32 volume someone else formatted; there is no mkfs outside the tests.
`Volume::open` refuses, with a typed `Error`, a bad boot sector or FSInfo
(`BadBpb` and the fault), FAT12/16 (`NotFat32`, by cluster count and the
FAT12/16 header fields: root entry count, 16-bit FAT size), mirroring turned
off (`Unsupported`) and a volume that needs a checker (`NeedsCheck`: clean bit
clear, hard-error bit clear, FAT copies that differ from entry 2 on);
`open_read_only` accepts those three; `open_trusting_first_fat` takes FAT 0 as
the truth and rewrites the other copies before the first change (`fsck_msdos
-y` repairs only FAT 0, so a volume it repaired opens only this way; owner
ruling 2026-12-19: a test and tool path only, which recovery never uses). It
creates directories and files, streams data (`write`, `write_zeros` for holes),
makes a file complete (`finish`), renames files (`rename_file`, across
directories; this is how 6K-4 moves a complete staging file to its final name),
removes files, aborts a writer, reads back (`FileReader`), `flush`es (FSInfo
free count and hint) and `close`s (clean bit last). Names: VFAT long names with
checksums, 8.3 generation (basis, case-only names without a tail, `~n` tails),
names compared without case against long and short names (`Exists`, never an
overwrite), `name::validate` (control and `"*/:<>?\|` characters, trailing dot
or space, Windows device names, `NameTooLong` past 255 UTF-16 units),
`name::map` from any bytes with a report of each change (a device name gets its
`_` before the final cut, so the result is always a name `validate` accepts),
and `free_name` for a collision-free `stem (n).ext`. A write past 4 GiB − 1
(`FileTooLarge`) or the free clusters (`NoSpace`) is refused whole before any
of its data is written: a refused call can leave only what every first change
writes before its checks (the dirty mark and, when trusting the first FAT, the
FAT resync), never data, an entry or a FAT entry of its own. `check_fits`
counts a file's data clusters only (not a cluster its directory may need, which
`create_file` checks). `create_dir` counts the new directory's own cluster. A
`finish` whose last, partly filled cluster finds none free (another writer took
it) answers `NoSpace` and drops the file as `abort` does, entry and clusters,
so `close` never marks clean a volume with its lost clusters. The volume counts
open writers: one dropped without `finish` or `abort` (an early `?`) leaves an
empty entry and lost clusters, so `close` then flushes everything but leaves
the volume dirty and answers `WritersOpen` (chosen over refusing to flush:
every finished file is durable, and a checker frees the rest). Each writer
carries a serial recorded for its entry's slot and forgotten when that entry is
deleted, so a stale writer can neither complete into nor delete a newer entry
that took the same slot, even one with the same name (`Stale`; `abort` deletes
nothing). Freeing a chain walks it first and refuses (`Corrupt`, nothing freed)
a broken chain, a loop or one that reaches the root directory's cluster; other
cross-links are not detected. A failure inside `flush` (the device, or an
FSInfo sector that no longer parses) sets the `Failed` latch. FAT entries keep
their reserved top 4 bits. Writes are ordered so that any cut leaves only what
a checker repairs (lost clusters, a dirty mark, stale FSInfo, FAT copies, a
long name followed by its short entry) and keeps every published file
(complete, and a flush returned after its `finish`; a rename does not publish,
and the file is published under its new name once a flush has returned after
the rename): contents before the FAT claim, a FAT commit flushes first and
writes FAT 0 then the others, an entry gets its chain only after a barrier,
removal and rename delete and flush first, a new name that reaches past the end
marker first zeroes (and flushes) every old byte past it in the sectors it
touches and the slot after it, and a name over a sector boundary is written as
deleted placeholders, then the short entry's sector, then the long-name sectors
back to front (macOS's `fsck_msdos` crashes on long-name entries that no short
entry follows; the first crash test found that). A file being renamed or
removed at the cut can be lost (its clusters lost, no name left): rename
deletes before it writes, so 6K-4's rename of each staging file to its final
name must cover that window with its completion record. The order is documented
in `src/lib.rs`. A per-directory index (folded names, short names, a tail hint)
keeps 65 534 entries in one directory under a second. Tests: 68 (9 unit, 59
integration) plus 2 opt-in lane X tests; an independent oracle
(tests/support/oracle.rs: chains, cross-links, lost clusters, both FATs,
long-name order, checksum and padding, dangling long names, duplicates, `.` and
`..`, FSInfo) and a test-only mkfs; every cut of a recorded export with all,
none and half of the unflushed writes, every file published under its staging
name, renamed and flushed again intact under its final name, and a volume the
writer would open again fully clean; names across sector boundaries removed and
renamed at every cut; every subset of the unflushed writes at every cut of a
same-directory rename of a straddling name (to a short and to a long name), of
directories growing over free clusters full of plausible old entries, and of a
new name written over old bytes past an existing directory's end marker (within
a cluster, across two linked clusters, and a one-sector name whose next slot is
the next sector's first); the FAT resync of a difference in a far FAT sector,
done and flushed before any other write; a refused call writing at most the
dirty mark and the resync; `create_dir` refused with nothing written when only
the parent's growth fits; a `finish` refused for space between two writers
leaving a clean volume; a dropped writer leaving the volume dirty at `close`,
which still flushes every change (its last operation a flush, nothing written
after it); stale writers against a newer entry in their slot (another name, the
same name, an empty file renamed in); `map` on a device name at the length
limit and on 20 000 generated inputs; hostile volumes (a looping root chain, a
looping file chain, a chain into the root, a broken chain (a link to a free
cluster, a free first cluster) refused with both FAT copies unchanged, 150
rounds of random slots and FAT entries: typed errors, no panic or hang); an
FSInfo sector lost before a flush; the reserved FAT bits kept; the 4 GiB − 1
limit on a sparse device; a full disk; fragmented and wrapping allocation; the
FAT limit of 65 536 slots; 24 seeded random runs against a model; bad boot
sectors, dirty, mismatched, device errors, a failed final flush, a removed
device; 512 to 4096-byte sectors and up to 64 KiB clusters. Lane X
(`--ignored`): macOS `newfs_msdos` volumes written by us pass `fsck_msdos -n`,
and 400 cut images repaired by `fsck_msdos -y` keep every flushed file; their
images go in a per-test folder under `TMPDIR` that is removed even when a test
fails. Off macOS each lane X test prints `SKIPPED: fsck_msdos not found` (or
`newfs_msdos`) and passes as a skip, which a qualification report must state as
a skip (C06). 30 mutants (orders, barriers, both FATs, claims, counts,
checksum, LFN flags and padding, validation, folding, tails, limits, dirty and
clean bits, FSInfo, the FAT cache, timestamps, media and cluster-count checks)
all fail it; three needed the tests added for them (a deletion over a sector
boundary, a foreign long name with a bad checksum, the dirty mark before a
first removal). The verifier's final round ran 41 independent mutants: 37
killed, 3 equivalent (M26: a removal's flush before freeing, which the FAT
commit's own flush gives; M27 and M28: short-name collision checks the name
index already covers, since it holds every short name) and F6 (`abort` without
its short-name filter) a gap. After the review fixes F6 fails
`a_stale_writer_cannot_touch_a_newer_entry_in_its_slot` together with the
serial check that now backs it (alone, beside the serial, it is equivalent). Of
14 mutants of those fixes (no pre-zero, the pre-zero unflushed, the slot after
the run not zeroed, `close` ignoring open writers, writers never counted, no
second cut in `map`, the root not refused, freeing while walking, `flush` not
latching, `finish`, `abort` or `delete` ignoring the serial, F6, F6 with the
serial) 13 fail the tests and F6 alone is that equivalent. Moving the
`WritersOpen` check in `close` before its flush, and freeing while walking,
each fail the new tests for them. Limits: no partition table is read (the
device is the volume); no directory removal or directory rename; no append to
an existing file; sector writes assumed atomic; one cached directory image;
names fold with Unicode's full uppercase, close to Windows' table but not the
same; the volume label is read, never written; cross-links other than into the
root are not detected when freeing. Not now (review minors): a volume tag in
each writer and handle (M3), `close` handing the device back on an error (M4),
loop detection while reading a file (M5; the file's size bounds the read),
splitting `volume.rs` (M8), `Display` for the errors (M9). Owner ruling
2026-12-19 (rulings section, 18): recovery does not open or trust a FAT
volume whose FAT copies disagree, such as one `fsck_msdos` repaired; the way
out is to re-export. `open_trusting_first_fat` stays a test and tool path
that recovery must not use, and 6K-5's admission must refuse such volumes.
Reading for 6K-4 (ours, not part of the owner's ruling): a cut between the
first FAT copy's write and the other copies' leaves the copies differing even
without `fsck_msdos`, so such a volume falls under the ruling and is
re-exported. After any other cut the volume is dirty (`open` answers
`NeedsCheck`) but its copies agree; the recovery spec's restart rule
(independently validate any candidate against the completion record before
counting it complete) still applies to it, read-only through
`open_read_only`. Whether such a dirty volume may be written again (a resume)
is for 6K-4 to propose to the owner, since `open` refuses to write it without
a checker.
Still for 6K-4: the `Destination` adapter over the second block device (blk1,
6K-1; Q8: one export disk, blk1, rescue only), finding the FAT partition,
refusing aliases, the source device and overlapping partitions, the
private-data warning, calling `check_fits` before creating each staging file,
staging names and the independently checkable completion record (covering the
rename window above), verification against source checksums, per-file outcomes
and continuing after a file's errors, validating every candidate again on
restart (read-only; a volume whose FAT copies differ is re-exported, owner
ruling 2026-12-19; resuming writes on a dirty volume is an open question for
the owner),
refusing installation media (Q15, also blk1) or any disk holding a Kura pool
as a FAT export destination, the "flush, reopen and compare" readback done
through the writer's own client on blk1 (`sumi-fat`'s reader on the same
`Volume`), or after closing that client, since under 6J-5's `sumi-blk` rule
a writer is refused while any other client is open and a second open
answers `BUSY`, the collision-rename mapping report, `.partial` and `.damage.txt`, the
metadata-loss report (owner, mode, 2-second times, local time from `sumi-tz`),
and the rest of the 6K checkboxes.

6K-4 export engine (recovery spec "Export and partial recovery"; K-E2;
owner ruling of 2026-12-19 on FAT copies): module `export` of
`crates/sumi-kurafs-serve` (kurafsd links serve, so the guest check covers
it, and the pool source and 6K-5's sessions live beside serve's pool code;
no new crate, no root manifest change; deps `sumi-fat` and a pure, no-SIMD
`blake3`). Pieces: `Destination` (a trait: names, fold, space, list,
lookup, create, write, finish, abort, read back, rename, remove, flush,
close, `read_only`, `damaged`, and `Fidelity` for the metadata it keeps);
`FatDestination` over `sumi-fat` with `probe` (refuses a Kura label at
block 0 or the last block and a GPT with a Kura partition, so installation
media (Q15) and pools are never written; finds the volume at byte 0, the one
FAT32 MBR partition (0x0B/0x0C) or the one GPT basic-data partition (all
entries read through the new `sumi_kurafs::gpt::partitions`), and refuses
overlapping, out-of-range or several candidates, a partition at sector 0,
a GPT signature beside a boot sector at byte 0, and a boot sector at byte 0
whose table area names an in-range FAT32 partition starting with a boot
sector of its own, as `Ambiguous`, a Kura label at the basic data
partition's start as a pool, and a disk with none as `NotFat32`: nothing is
ever formatted) and `Window`, which
keeps every write inside the partition; `Source` with `PoolSource` (salvage
reads, live or snapshot view, never a write) and `select`, which walks a
volume, skips symlinks and paths past 64 levels, and marks a file private
unless it and every directory above it are open to others; `prepare` (plans
names and space, reads and validates the record, writes nothing);
`execute` (stages, verifies, records, publishes, reports) and
`execute_watched`, the same with the spec's cancel and progress (a `Watch`
asked before each file and between chunks; a cancel drops the file being
copied, verifies, records and publishes what is staged, writes a record
reserving nothing and closes the disk cleanly: `Stop::Cancelled`, and a rerun
goes on from it; `Progress` counts files attempted and source bytes read
against the plan's totals); and `check`, restart validation alone. On the disk each job has a folder `<id>.KEX` in
the target (first four bytes of the job id); files are staged there as
`<n>.TMP` and the record is `<generation>.REC`, all uppercase 8.3 names in
one directory slot, so a cut leaves each whole or absent. A run first
writes a record reserving the first batch's staging numbers, and every
record reserves the next batch's (half-open `from..to`; a closed record
none), so after any cut each staging file of the job is one its newest
record identifies: in that range, or the staging name of an entry still
staged (a published entry's is free again). Each file:
`check_fits`, then streamed into a staging file while its BLAKE3 digest is
taken; at each batch's end (64 files or 32 MiB, growing with the job,
capped so its staging files always fit the job folder's 65 534 entries) a
flush, every staged file read back through the same `Volume` and compared
with the digest (a mismatch is removed: `VerifyFailed`), a new record (every
file so far with final name, staging name, length and digest; a BLAKE3
digest over the whole in derive-key mode with a public context, which
detects torn or foreign files and proves no authorship, the job and source
ids inside tying it to the job and its generation checked against its file
name; at most 64 MiB, else `RecordTooLarge`; decoding
refuses unsafe names) written, flushed, read back and decoded before any
rename of its batch (one that reads back wrong is removed and stops the job,
`RecordUnverified`), this job's older records removed after, then the renames and a
flush; a last record marks the job closed. Restart validation counts a
record entry only when its final name reads back with the recorded length
and digest, so a cut inside a rename (K-E1 can lose that file) never counts
a file twice or one that is gone; a counted file is not copied again, and a
lost one is planned again. The job never removes or replaces a file it
cannot prove it made: it removes only staging files its newest record
identifies, its own older records, and files this run made; everything else
it meets is left and reported (`Left`, `Report::left`, `Left::text`): a
staging file or record its record does not identify, half of an earlier
partial pair (never `AlreadyPartial`), or a file under a short name alone
with a lost copy's bytes (a checker's leftover, or the user's own file);
their names stay taken and the file is exported again under a numbered
name. Damage on the export disk (a file or directory there that does not
read: `sumi-fat`'s `Corrupt`) is `DestFault::Damaged` for that entry only:
validation counts it as not exported and names it (`LeftReason::Unreadable`),
planning refuses files bound for a directory that does not read
(`Refusal::DamagedDirectory`), and both go on; but `sumi-fat` refuses every
change after damage, so `prepare`/`check` report `damaged` and `execute`
writes nothing (`Stop::DestinationDamaged`, also at the next change when
damage is found mid-job; its text says to format the disk on another
computer and export again, never to run a checker); a published file's
directory that does not open or list is named too; a target path, target
listing or job folder that does not read leaves nothing to validate and
`prepare`/`check` answer `Err(DestinationDamaged)`; only device errors are
`DestinationLost`, a volume opened to check answers `Stop::ReadOnly`, and a
record that cannot be made for another reason (a full job folder) stops the
job with `RecordNotWritten` and still closes the disk. Damaged files are left out by default
(`Damaged` with the summary); with best effort they become `<name>.partial`
(offsets kept, unreadable bytes as zeros) and `<name>.damage.txt`
(original length, verified, unreadable and hole ranges, each damaged unit
and whether one checksum covers the whole extent), named as a pair, the
report renamed first. Names go through `name::map`; a name the folded names
of the directory (existing entries and this job's own plan) already hold
gets `stem (n).ext` (or is skipped with `Collisions::Skip`), the mapping is
in the report (`Report::mapping`), an existing directory is merged into,
never replaced, and a source name equal to the job folder's gets a `_`.
A source path whose components are not Kura names the record's decoder
takes back (empty, over 255 bytes, `.`, `..`, `/` or NUL) is refused
(`BadPath`). A resumed job places a new file in the directories the first
run gave its source directories, each level's name changes and rename taken
from that level's own name (never from a kept file's).
Outcomes per file (`Exported`, `AlreadyExported`, `Partial`,
`AlreadyPartial`, `Damaged`, `Refused(TooLarge | Collision | NoFreeName |
Duplicate | BadPath | DamagedDirectory)`, `NoSpace`, `SourceError`, `DestinationError`,
`VerifyFailed`, `Unconfirmed`, `NotAttempted`); a file's own failure is its
line and the job goes on; a lost source or destination, damage on the
destination, no room for the record, a bad target or another job's folder
stops it (`Stop`), keeping
every line so far. Warnings for the private-data notice: an unprotected
destination, private files (the notice says they are on the disk and
readable by anyone who has it), files of accounts other than the exporting
one (`Job::account`), and coarse times (FAT keeps no owner or mode,
2-second local times). FAT volumes: copies that
disagree are refused by `open` and by `open_to_check` alike
(`OpenRefusal::ReExport`, "format it on another computer and export
again"); a dirty volume (or one with disk errors recorded) whose copies
agree is refused for writing (`OpenRefusal::NeedsCheck`) and opens through
`open_to_check` read-only, where `check` validates what an earlier export
left on it and `execute` writes nothing; `open_trusting_first_fat` is never
used. A volume a checker repaired that is clean with agreeing copies cannot
be told from one closed cleanly: it opens for writing, and a resumed job
writes to it after validating every file its record names. For 6K-5 and 6K-6: `probe`, `FatDestination::open` and
`open_to_check`, `select`, `prepare` (with `Prepared::bytes`/`free` for the
size question, `warnings` for the notice and `damaged`), `execute_watched`
(`Watch`, `Progress`), `check` (`Checked::damaged`),
`OpenRefusal::message`, `Warnings::text`, `Left::text`, `DamageSummary`. Tests
(`crates/sumi-kurafs-serve/tests/export`, 82, using `sumi-fat`'s in-memory
device, oracle and test-only mkfs, a scripted source and real pools, with
the reviews' cases in `guards.rs` (the earlier probe files `verifier.rs`
and `v114.rs` are gone: their GPT probes moved to `destination.rs`, their
short-name probes to `guards.rs`, and the rest duplicated `guards.rs` tests
with stronger assertions); and 5 unit tests):
the happy path, a rerun and the closed record, the source never written (a
pool's disk image unchanged), damage left out and best effort pairs
(scripted and a real pool block broken on the disk), a sparse file that is
not damage, whole-extent marks, collisions and case with the mapping and the
skip mode, the job folder's name, too large and no space refused whole, a
full disk mid-job, per-file errors going on, a lost source and a lost
destination (a fault at every fifth write from the 40th: refused when the
copies differ, else validated read-only and nothing written), failed flush
and close, renamed files `Unconfirmed` after a failed flush, the warnings
and their full text, other owners against the exporting account, the private
flag by file mode and by directory modes, another source's record, another
job's folder, a file target, a changed published file exported again, a
corrupted copy not published, a record that reads back wrong, a record whose
digest fails counting nothing, unsafe names in a record, names taken between
plan and run, every left case (a user's identical `X~1.TXT`, a short-name
lookalike, half a pair, an unidentified staging file and record) never
removed and a kept file never reported, the batch cap, the probe cases (one
and two GPT basic data partitions, overlapping GPT partitions, a GPT beside
a boot sector, a Kura label at a basic data partition's start, an MBR
partition at sector 0, the jump byte, a whole-disk volume beside an MBR
FAT32 partition both ways and boot code that only looks like an entry), damage on the
export disk (a published file broken since, a broken lookalike, a damaged
directory, a directory that opens but does not read, damage found mid-job,
FAT refusing changes as damage after a damaged read, a destination that
reports damage: validation and planning go on, nothing is written), the
staging numbers (the reservation's exact bounds, a finished job's old
staging names left, a reservation past files left across a stop, numbers
reserved again in time after failed files), the cleanup paths by fault
injection (a failed partial rename taking its report and staging, a failed
report rename taking both staging files, a failed rename taking its
staging, no room for the batch record taking the batch back), refused files
counting for nothing, a record under another generation's name, the third
review's cases (a resumed job placing new files by each directory's own
name, never a kept file's; source paths that are not Kura names refused;
a cancel between files and inside a file, with a rerun going on and the
cancel's record freeing published staging names; progress against the
totals; a record that cannot be made stopping the job and still closing
the disk; a batch that never verifies reserving numbers again; a published
file's directory that does not open, named; staging files beside a torn
record and no valid one left; user files everywhere surviving five runs
with stops; a damage report that reads back wrong publishing neither half;
a report that cannot be staged taking its partial; a damaged record left
while validation goes on; a reservation alone, and entries alone, keeping
numbers from reuse; the damage text naming no checker), and every cut of a 7-file export (pre-existing names, a
damaged file, batches of two) with all, none or half of the unflushed
writes: copies that differ refused to write and to check, dirty-but-agreeing
validated read-only with no write, every name published before the cut
counted, nothing counted whose bytes differ, each source at most once; after
a checker's repair (a test helper) the volume opens clean and the resumed
job puts every file where its line says, any other file being one it
reports as left (never an unrecorded staging file), with the uncut run's
names when nothing is left. 99 mutants: the 42 of
the first two passes (verification, readback, record, `check_fits`, best
effort, leftovers, record order, restart, FAT refusals, the Kura label,
names, the live name check, per-file errors, the private flag, another
job's folder, the record digest, reservation and left files, GPT rules,
warnings, batch cap, decoder names, record readback, `Unconfirmed`, holes,
the closed flag, file and directory modes, the 64 MiB check, the read-only
guard) and 32 for the second review (damage mapped as loss or not noted,
damaged entries not named, damaged directories stopping the plan or planned
into, `execute` writing to a damaged destination, published staging names
claimed, the whole-disk-beside-MBR check and its bounds, the generation
unchecked, each reservation bound, files left not skipped by the next
reservation, the closed record reserving, the low-numbers threshold, each
cleanup path, refused files counted, the GPT partition's label, MBR start
0, the jump byte) and 25 for the third review (each kept directory level's
change bits and rename, cancel between files and inside a file, cancel
without publishing the batch, without its record or with a reserving one,
progress bytes and calls per chunk, no reservation after an unverified
batch, a record fault taken as loss, unopenable and unlistable directories
not named, the read-only stop as loss, non-Kura names planned, the damage
text advising a checker, a folder with no valid record claiming every
staging file, the report not verified, a damaged record stopping `prepare`,
the partial kept when its report fails, the reservation's end and the
entries' numbers not passed, `ends_writing` without damage, and the
updated forms of the earlier ones) all fail the tests but two: the 64 MiB
record check has no test (it needs some 300 000 files; without it the
readback fails and the job stops with `RecordUnverified`), and the damage
flag on a short readback is unreachable with `sumi-fat` (it answers
`Corrupt` itself, which sets the flag, before a read can come up short;
kept as defence in depth). `execute`'s read-only guard, equivalent in the
first passes, is now killed: it gives `Stop::ReadOnly`. Gaps: no KuraFS
destination in 6K-4 (a Kura destination is a second, writable pool with its
own opener, which `probe` refuses by design, and its sessions and admission
belong with 6K-5; Q8 gives rescue one export disk): built as its own step,
6K-4b, after 6K-5 (below); no guest run
(6K-1's blk1 does not exist); extended MBR partitions are not followed and
GPT is trusted after the probe's checks only; empty source directories are
not exported; verification reads back through the same `sumi-fat` volume,
by the chain in its cached FAT and the entry in its cached directory image,
so it proves what the device returns for what the writer believes it wrote,
not what the medium holds; each record is rewritten whole (a job of many
thousand files pays for that) and is limited to 64 MiB; a record whose
digest fails counts nothing and a rerun gets numbered names; files left are
never cleaned up by the job; a disk where damage was found takes no writes
at all (format it on another computer and export again), and damage the job
never reads is not found; the spec asks to continue independent files after
localized errors and to stop affected writes, and on a damaged disk this
reads every write as affected (ruling 17, accepted by the owner
2026-12-19), so the first rule holds for
validation and planning only; the engine cannot tell a checker-repaired
volume that is clean with agreeing copies from one closed cleanly, so it
writes to it after validation, while a volume whose copies disagree (what
`fsck_msdos` leaves) is refused by the owner ruling and whether a dirty
volume may be written is the owner's open question (ruling 7); a damaged
target path or job folder stops `prepare` and `check` instead of being
named; metadata loss is reported as warnings, not per file.


6K-5 destination admission and export sessions (recovery spec "Export and
partial recovery" and "Entry and trust"; invariant K-E3, and K-R2 amended;
owner rulings Q8, Q15 and 2026-12-19's on FAT copies): modules
`export::admit` and `export::session` of `crates/sumi-kurafs-serve`, beside
6K-4's engine (kurafsd links serve, so the guest check covers them; no new
crate, no new dependency, no wire change). *Admission* has three steps and
writes nothing in any of them. `inspect(node, device, Context)` takes a
device opened without write rights; it refuses the pool's own node
(`Context::source_node`, `/dev/blk0`) as `SourceDisk` and every node but
`EXPORT_NODE` (`/dev/blk1`, Q8) as `NotExportDisk`, both before reading
anything; it then opens the volume as the engine would (`FatDestination::open`,
`open_to_check`), so it refuses what 6K-4's `probe` and `sumi-fat` refuse:
a Kura pool, an ambiguous layout, no FAT32, an unusable volume, and a volume
whose FAT copies disagree, dirty or not (the 2026-12-19 ruling; K-E1's
volumes); a Kura label that decodes (`Label::decode`, seal checked) and
carries the source pool's UUID (at block 0, the last block, or a GPT
partition's first or last block) is the pool's own disk reached through
another node, `SourceDisk`; any other Kura pool is `Volume(KuraPool)`. That
is how installation media (Q15: a Kura pool on `blk1` with the volume
`install`) is told apart from an export disk: by the Kura label or GPT Kura
partition the probe finds before it looks for FAT, never by opening the
pool. A dirty volume (or one with disk errors recorded) whose copies agree
is a `Candidate` for `Access::Check` only. A `Candidate` holds no device:
its `Identity` (node, size, `Layout` as the probe found it (`locate`, so a
GPT known by its backup header alone is a GPT), the volume's byte range,
serial and label, and a BLAKE3 derive-key digest, public context
`org.sumi.kurafs.export.identity.v1`, over those, sector 0, sector 1 when
the volume does not start at byte 0, and the volume's boot sector: sectors
`sumi-fat` never writes), its `alias()` (the serial as `7C42-A891`) and
`describe()` (the line the operator confirms). The operator's confirmation
is a `Consent::confirmed(&identity, access, now)`: it names the digest, not
a device, lasts `CONSENT_TTL_NS` (120 s, as `privd`'s approvals), and is
neither `Clone` nor `Copy`. `Candidate::admit(consent, open, ctx, owner,
now)` consumes it (one confirmation, one session) and checks it before
anything else: a consent for another disk is `WrongIdentity`, an old (or
future-dated) one `Expired`, a write consent on a check-only volume
`CheckOnly`; `Sessions::admit` checks `Busy` before that. Only then is
`open` called, the opener of the export disk with write rights, so a
refused consent or a busy disk never opens a writer; the opened device is
inspected again, and one that is no longer the disk shown is `Changed` (or
the refusal it now earns, such as installation media swapped in).
*Sessions*: a `Session` binds the identity, access and owner and gives one
destination, `Session::open` (before the consent expires, else `Expired`):
it reads the identity sectors again (a different digest `Stale(Changed)`,
`Gone` `Stale(Lost)`, any other device error `Stale(Unconfirmed)`), then
opens a `FatDestination` over a `Guarded` device, for writing or read-only
by the access; opening the volume probes it again, and every refusal there
is stale too (`Changed`: a Kura pool, copies that now disagree, a writing
session's disk that became dirty, the volume found elsewhere; a device
error `Lost` or `Unconfirmed`), never a plain refusal. (`open_device` gives
the `Guarded` device alone.) `Guarded` holds a clone of the `Identity`; it
reads the identity sectors again (at most three) and compares the digest
before the first write after the open and after every flush, the write
phases `sumi-fat` orders its writes in; a change latches `Stale(Changed)`
and the write and everything after it answer `Gone`, so the engine stops
(`Stop::DestinationLost`, or `CloseFailed` at the close's clean mark) with
nothing written to the new disk; any `Gone` from the device latches
`Stale(Lost)` and a failed identity read `Stale(Unconfirmed)`; a stale
session refuses every read and write even once the device answers again; a
check session refuses every write and flush there too. Dropping or closing
the destination ends the session (`Done`); another export is admitted
again. `Sessions` keeps one session holding the export disk (Q8): it holds
it while admitted, open, or stale with its `Guarded` device still alive
(`holds_disk`: the device is the driver's one writer until it drops, which
`Shared::held` tracks apart from the state); a second admission meanwhile
is `Busy`; only the owner reaches a live session; `end`/`connection_closed`
release an admitted session at once and an open or stale one when its
device goes; `expire` releases an admitted one past its consent. No uid is
consulted: in rescue the authority is the physical console's confirmation
(rescue runs without `privd`). *Media generation*: the contract asks to
revalidate "device identity, media generation"; `sumi-blk` reports no
media generation, so the stand-ins are the identity digest and 6K-1's rule
that a detach ends the driver's client connections. Inside a session that
is enough to see a replug (`Gone`). Between `inspect` and `admit` (two
connections) it is not: the same disk pulled and plugged in again with its
identity sectors unchanged but its files changed elsewhere is admitted
(the test `gap_a_same_disk_change_before_admission_is_not_seen` pins it).
*What 6K-1 must wire*: `devd` binds the second virtio-blk device at
`/dev/blk1`, kept by the rescue `kurafsd` alone: K10's `check_raw_disk`
must keep `/dev/blk1`, any path below it and any path holding it out of
every view but the rescue `kurafsd`'s exact keep, as it does for
`/dev/blk0` (6J-6's K-R4 console "with no raw device" relies on it), and
K-R3's `sumi_config::rescue_stage` and `rescue.conf`'s `ns` must allow it
for that node alone (a K-R3 amendment); a `sumi_fat::Device` over `BlkDisk`
(each `DiskError` onto its `DeviceError`, a closed or timed-out channel
`Gone`); `inspect` given a connection opened without `WRITE` and closed
after, `admit` (through `Sessions::admit`) given an opener that opens a
new connection with `WRITE` and is called only after the consent and the
busy check passed (`sumi-blk` then admits it as the one writer); `Context`
from the mounted pool (`/dev/blk0`, its UUID); blk0 stays behind
`ReadOnlyDisk` and is never given to admission; a detach or media change
of blk1 must end the driver's client connections (`Gone`), since `GetInfo`
is asked once at open and a capacity change alone is not seen; a media
generation or attach counter that the driver reports for blk1, bound into
`Identity` and compared with the digest, which narrows the replug gap
above (6K-1b: to changes the driver does not signal); the owner key of the admitting connection,
`Sessions::connection_closed` on its close and `Sessions::expire` from the
clock. 6K-6 adds the wire requests (inspect, consent, run, end; a
`kura.maintenance`-style op set with strict rows if ever needed outside
rescue), the console's confirmation and a `Watch` that stops the run when
the owner goes. Tests: `tests/export/admission.rs` (27: a refused node never
read, the pool's own disk by node and by label (raw at both ends, a GPT
partition's first and last block; a label whose seal fails is no label),
installation media and other pools, two FAT32 partitions, a blank disk,
mirroring off, FAT copies that disagree clean and dirty, a device gone while
inspected, a dirty volume admitted for checking only and a write consent
refused, a check consent never writing a writable disk, nothing written
through inspection, admission, open and prepare, the identity's alias,
label, describe line and layouts, an export leaving the identity unchanged
on whole, MBR and GPT disks with one check per write phase exactly, a
consent for another disk, a disk swapped or its table changed after it was
shown, installation media swapped in, a disk made dirty after it was shown
(`Changed`), old and future consents and a late open, the opener called
only after the consent (every refusal before it uses an opener that fails
the test if called; a failing opener refuses as its device), one
destination per session, a disk swapped, made dirty or pulled before the
open, a volume that no longer opens at the open (an `Io` in the FAT, copies
that came to disagree under both accesses, a Kura label written over it:
all stale), an identity that cannot be read again (`Io` on sector 0: at the
first write phase nothing written, `Stale(Unconfirmed)`, `DestinationLost`;
at the open `SessionError::Stale(Unconfirmed)`), a check session's device
from `open_device` refusing writes and flushes, a disk swapped between plan
and run on all three layouts (nothing written to it, one check), a swap
after every flush of a run (never a write to the new disk; what was
published before stays readable on the old one), a replug at once (stale,
nothing after it), a GPT found by its backup header alone, a partition
moved in a backup-only GPT (the digest unchanged; stale at the open),
`Sessions`' busy,
owner, end, connection close and expiry, a stale session holding the disk
until its device drops, and the media-generation gap pinned), 3 unit tests
in `export/session.rs` (each identity sector, the size and a whole-disk
volume's FSInfo not being identity; `Gone` on a read, write, flush or the
identity read latching; a check session never writing; the held flag
cleared at drop) and two `compile_fail` doctests (`Consent` neither `Copy`
nor `Clone`). Mutants, run in a `git checkout-index` copy: 28 in the first
round; in the fix round those 28 again on the new code and 18 more, all 46
failing the tests. The first round's: a flush that
keeps the phase fresh, a check that always matches, no source-node check,
no export-node check, the source label never matched, the consent's digest,
expiry, future date and access unchecked, admission or open without
inspecting again, the access ignored when inspecting again, a dirty volume taken as
writable, `Gone` not latched, the stale state not enforced, a stale state
overwritten at drop, drop not ending the session, sector 0, sector 1, the
boot sector or the size left out of the digest, the layout always MBR, the
check counter, a check session allowed to write (killed by the unit test alone: `sumi-fat`'s
read-only volume refuses first), no `Busy`, any owner reaching the session,
ending an open session freeing the disk, and a late session still opening.
The fix round's: `revalidate` passing a non-`Gone` read error (the
verifier's survivor), every device error taken as `Lost`, a device error
at the volume's open taken as `Changed`, a refusal at the volume's open or
a failed identity check at the open not latched, a check session's device
writable through `open_device` (m09), the writer opened before the consent
is checked, `Busy` checked after the writer is opened, a failing opener
ignored, the device's drop leaving it held, `holds_disk` ignoring the held
device, `open_device` never marking it held, `end` or `expire` freeing a
stale session's disk while its device is held, a GPT partition's last
block not searched, the label's seal not checked, a volume found elsewhere
accepted, and `Consent` made `Copy` (the doctests); the review's m07 (made
dirty between inspection and admission) and m10/m11 (a refusal or `Io` at
the open a plain refusal) have their tests above. Gaps: no guest run (no `blk1` before 6K-1); no wire or CLI
(6K-6); no media generation (above), so a same-disk replug between
inspection and admission with its identity sectors unchanged is admitted,
a disk whose identity sectors equal the confirmed one's byte for byte (a
`dd` copy) is that disk to admission, and a medium swapped in the middle of
a write phase without the driver ending the connection takes that phase's
writes (the next phase is refused); the identity is not checked before
reads, only before writes (reads change nothing, and a run is stopped at
its next write); `FatDestination::open` stays public (6K-4's tests use it),
so that `kurafsd` reaches the export disk only through a session is for
6K-1's and 6K-6's reviews to check; Kura export disks are admitted since
6K-4b (below).

6K-4b a KuraFS export destination (recovery spec "Export and partial
recovery": `kura copy-out` may target "a distinct writable KuraFS or FAT32
disk", and on KuraFS "retain representable attributes under explicit
destination authority"; invariant K-E4 new, K-E2 and K-E3 amended; owner
rulings Q8, Q15, 6K-4 ruling 17 and the default below): module
`export::kura` of `crates/sumi-kurafs-serve`, beside the FAT destination
(no new crate, no new dependency, no wire change; the guest check of
`kurafsd` covers it). **What exported files keep is owner-accepted by
default, 2026-12-19** (the owner's standing instruction "use the defaults
for anything not answered"): a file exported to a Kura-format disk keeps
the source's owner, group, mode and exact modification time. That is the
only owner decision made for 6K-4b. That no incomplete copy keeps set-id
bits is the coordinator's direction of 2026-12-20 (review round 1), not an
owner ruling; every other choice below is the implementer's (rulings, next
section). *Authority*: the "explicit destination authority" the spec asks
for is the operator's K-E3 consent, given on the `describe` line that ends
"files keep their owners and permissions", for a disk admitted under
K-E4's content rule (ruling 14). *Which pool*: after the FAT probe found a Kura
pool and the source pool's label was ruled out (`SourceDisk`, unchanged),
admission asks `kura::inspect`: the pool raw on the whole device (its label
at block 0, no GPT backup header at the end) or the only, Kura-type,
block-aligned partition of a GPT; opened `ReadOnly` through a view that
refuses every write; and holding exactly one live volume, a file volume
named `export` (a home being removed, which `Pool::volumes` leaves out,
counts: `Pool::pending_homes` must be empty), no system, and no
installation record or one with no default system, trial or provisioning.
A raw pool's range is its label's own size, which may be less than the
device's (shown so in `describe`). Anything else stays `Volume(KuraPool)`:
installation media (Q15), system disks, other pools, a pool that does not
open. The candidate is `Format::Kura`, `Access::Write`, its alias the pool
UUID's first four bytes, its `Identity::pool` the UUID; the identity digest
now binds a format byte. *Sessions*: `Session::open_kura(ours, now)` beside
`Session::open`, each refusing the other format (`SessionError::Format`,
nothing read); it checks the identity as `open` does, then
`KuraDestination::open` (or `open_to_check` for a check consent) finds the
pool again, applies the rule read-only, opens it `ReadWrite` and applies the
rule again; a pool found elsewhere or of another UUID is `Stale(Changed)`.
The `Guarded` device, consent, `Sessions` and their checks are unchanged.
*The destination*: its own `Pool` over the guarded device's window, its own
commit policy (each `flush` a commit, refused while a writer is open; the
close is the last; and, since review rounds 1 and 2, a changing call
commits first once the pool holds `DIRTY_COMMIT_BLOCKS` (8 MiB) changed
blocks or its reserving pool calls would pass `BATCH_OPS` (64) since the
last commit, every reserving call counted, writers open or not; a call
refused for room commits and retries (pool.rs "Space"), as `kurafsd`
does, and since review round 3 with the keep shortened to four roots
first (`Pool::press_keep`, new; since round 4 it works only on a pool
opted in with `Pool::give_history_for_room`, which the destination alone
does, ruling 24); nothing else commits; a commit error latches as the
disk's damage or loss), the engine's job folder, staging files and records
kept as on FAT. Its free space (since review round 3) is the volume's data
room as the pool's own reservation rule answers it (`Pool::room`, new in
`sumi-kurafs`), the call's own metadata counted, and `check_fits` asks the
same room. Each staging file is
created with the source's uid, gid and mode less the set-id bits and
finished with the source's mtime; a complete file whose readback matched
is published with its full mode (`Destination::publish`: the mode set on
the staging copy, then the rename, each retried after a commit like any
call, since review round 3); a partial copy never has set-id bits, and
`create` clears them whatever it is asked; a damage report takes the
owner with `mode & 0o666`; directories,
the job folder and records belong to the `ExportOwner` the destination was
opened for, mode 0700/0600. `Fidelity`: owner and mode kept, 1 ns, UTC,
files to 16 TiB, names to 255 bytes (`name_bytes`). Names map only what
Kura or its record refuses (`/`, `\`, control characters, bytes that are
not UTF-8, `.versions`, empty and dot names, and names over 255 bytes, cut
by bytes keeping the extension). `rename` refuses a taken name (Kura's own
rename replaces). An engine `Damaged` latches and refuses every later
change and commit (6K-4 ruling 17, as on FAT); `NotEmpty`, `Busy` and `Invalid`
are the new `DestFault::Unexpected`, which stops the job as a loss does.
*The engine*: `execute`, `execute_watched` and `prepare` keep their control
flow; five changes were needed and are recorded here (the fifth since
review round 3: before each staging file the engine checks that the file
leaves two records' room, `Exec::leaves_record_room`, so a file that does
not fit is refused alone and no batch loses its record; it holds on FAT
too, K-E2);
`Destination::create` takes a `NewFile` (mtime, and the source's
`FileOwner` for an exported file, its partial copy and its damage report)
instead of a bare mtime; a complete file is published with the set-id bits
its staging copy was made without, in one step with its rename
(`Destination::publish`, whose default, FAT's, is the rename alone;
`Staged::keep_mode`); names are measured by a `names::Limit`
(UTF-16 units on FAT, bytes on Kura); and `Warnings::private_data` no
longer requires an unprotected destination, with a sentence for a disk that
keeps owners. Tests: crates/sumi-kurafs-serve/tests/export/kura.rs (13):
owner, group, mode with set-id and sticky bits and nanosecond times kept,
the export's own directories and records 0700/0600 for the export owner; a
partial copy and its report; fidelity and the warning text, a 5 GiB file
planned and refused for space only; byte names, case kept apart, the
unsafe ones changed, a 254-byte name numbered within 255 bytes; rename
never replacing; every cut of a recorded six-file export (none, all or half
the unflushed writes kept: each kept file's bytes the source's, none twice,
the kept set never shrinking, each resumed run completing with the uncut
run's files); admission whole and on GPT; installation media raw and on GPT,
system-disk shapes, a service volume, another name, no volume, a
provisioned pool, the source pool raw and on GPT, a second or non-Kura GPT
partition, a raw pool beside a GPT backup header, a backup label alone all
refused; a session through the guarded device (nothing written before the
run, the label never written, the format refused both ways); a check
session writing nothing; another pool or a second volume before admission,
after it and after the open (stale, nothing written, the new disk never
written); damage stopping every write and commit, the close refused; and a
direct open of media refused with nothing written (a bad installation-record
copy, which a writable open would repair, stays bad). The FAT suite is
unchanged but for the `NewFile` argument. Mutants: 44, written by hand in a
`git checkout-index` copy (23 on admission and sessions: partition count,
type and label, the GPT backup header, the volume count, name and kind,
provisioning, systems, default and trial, the source check's order, the
access, the old rule, both format checks, staleness, the read-only first
look, the rule after the writable open, the alias, a writable inspection,
the UUID comparison, the digest's format byte; 21 on fidelity, names and
damage: owner, group, set-id bits, mtime, the export's own modes and
owner, the engine passing no owner, the report's mode, the fidelity
fields, `\` and `.versions`, rename replacing, damage not latched or not
refused, the warning, case folding, FAT's size limit, flush with a writer,
a read-only close). 38 fail the tests; the 6 that pass are equivalent
through the public API and kept as defence in depth: the volume name and
the record's system, default and trial checks (a lone volume is found again
by name; a pool with one file volume cannot hold a system the record names,
since a selected system cannot be removed), the rule after the writable
open (nothing changes the pool between the two opens), `open_kura`'s UUID
comparison (the UUID is in the label sector the digest covers) and the
format byte (no disk has the same identity sectors in both formats). Gaps: no
guest run and no CLI or menu (6K-6 picks `open` or `open_kura` by
`Identity::format` and gives the `ExportOwner`); no tool prepares a Kura
export disk; directories the export makes do not keep the source
directories' owners and modes; restart validation checks bytes, not
owner, mode or time; the data room is the pool's answer for now, so
metadata made later can still shrink it past what the destination keeps
(a file then meets `NoSpace` in its write, refused whole, or a record
`NoSpaceForRecord`; review round 3's sweep of 220 cases reached neither); with one
`now_ns` for every commit, blocks released during an export are freed only
through the keep shortened under pressure; verification reads back through
the destination's own `Pool` and its node cache (as on FAT, what the
engine believes it wrote, not the medium);
the short-read check in `read_file` cannot be reached through a real pool
(kept as defence in depth); a name on the disk that is
not UTF-8 is listed lossily; a pool this build reads but cannot write
(unknown `ro_compat`) is admitted and then `Stale(Changed)` at the open;
the writable open may settle what the pool's last session left, through the
guarded device after the identity check.

6K-4b review round 1 (verifier FAIL, quality and spec BLOCK; fixed): a pool
with `export` and a home being removed was admitted, as `Pool::volumes`
hides it (now refused by `pending_homes`); one file was held in memory
whole until the next flush (now the dirty bound), and a batch could
exhaust the metadata each call reserves (the call bound narrowed it; it
held only after round 2 counted every reserving call and retried a refused
one after a commit: the round-1 claim that it "never runs out" was wrong); staging and partial
copies kept set-id bits (now cleared until publication, the coordinator's
direction); the authority the spec names is now tied to the K-E3 consent
(ruling 14); `NotEmpty`, `Busy` and `Invalid` are `Unexpected`, not `Lost`;
a raw pool smaller than its device is placed and shown at its own size;
docs fixed (the record wording, the export owner's files, names, times).
New tests in tests/export/kura.rs (22 in all): a pending home refused by
inspection and by a direct open with nothing written; a raw pool smaller
than its device; the cut test over set-id files (no staging copy with
set-id bits at any cut, published set-id files whole, kept and resumed
files' owner, group, mode and time the uncut run's); a long-file cut test
(9 MiB, commits inside its write, cuts around every flush and a stride);
dirty blocks bounded over a 12 MiB write with the writer open; 120 set-id
files in one batch; a full disk mid-job refusing files whole; `Lost`
latching after a gone device answers again; a multibyte extension near 255
bytes, cut and numbered; a `.versions` target `BadTarget`; a failed finish
(full pool) unlinking the file. Mutants: 20 more, by hand in a `git checkout-index` copy
(the pending-home check, the pool's own size, each commit bound, the
call count and its reset, a commit error's latch, `set_mode` committing
first, staging keeping set-id bits, set-id never given back or given to a
partial copy, `set_mode` doing nothing or keeping only the set-id bits,
`set_mode` before the rename, a failed finish keeping its file, `Lost` and
`Unexpected` latching and stopping, `Busy` as a plain fault, pacing skipped
in writes or renames); 17 fail the tests. The 3 that pass: a commit error
not latched (equivalent: a failed commit fails the pool, whose every later
call answers `Failed`, already `Lost`), and `Unexpected` not stopping the
job or `Busy` taken as a plain fault (no state the export makes earns
`NotEmpty`, `Busy` or `Invalid`, so no test reaches them). The first
round's 44 were not run again; the code they mutate is unchanged but for
the fault map, `flush`'s commit and the pacing before each changing call.

6K-4b review round 2 (verifier and spec PASS, quality BLOCK; fixed): small
pools refused most files `NoSpace` (a 32 MiB pool, 50 files each in a new
directory: 26 refused; seven-level paths: 104 of 120), since the call bound
counted pace calls, not the pool calls that reserve room (a directory made
two, a set-id mode and a finish's fallback unlink none), and no `NoSpace`
was retried after a commit as the pool's caller rule asks. Now every
reserving pool call goes through `reserving`, which counts it and on
`NoSpace` commits and retries once; `pace(n)` commits first when a call's
`n` reserving calls would pass the bound. The rename and the kept mode are
one step, `Destination::publish(from_dir, from, to_dir, to, mode)`, which
replaces `set_mode`: on Kura it commits first, renames (a rename refused
for room commits and retries, nothing of the step being done yet), then
sets the mode with no commit between; a refused mode unlinks the file
uncommitted (an unlink draws on the freeing margin a refused mode cannot
take), and should that be refused the disk is latched lost so nothing more
commits. A rename back to the staging name was tried first and dropped: on
the probe pools it was refused whenever the mode was (both draw on the same
room), and the disk was lost. This also closes the verifier's M1 (a failed
mode followed by a pacing `remove` could commit the file without its mode).
Minors: a finish whose fallback unlink fails answers its first fault (the
staging file stays for restart to remove); a commit answering `Damaged`
latches damage only, and `change` checks damage before loss; "each flush is
one commit" became "at least one"; `create` masks set-id bits as a second
guard; `Unexpected` is reached by a unit test (map and latch) and an engine
test (the job stops), and no export-disk state earns it from the calls made
today (`Busy` only from calls never made, `Invalid` from symlinks the pool
cannot make or a directory moved into itself), so admission needs no rule
for it. Docs: K-E4's heading states the pending-home rule; its "Commits",
the module docs and the gaps say what is built (the free-space estimate
stays optimistic: near full a batch can leave no room for its record, and
the job stops `NoSpaceForRecord`, as on FAT). New tests (tests/export/kura.rs,
28 in all; two unit tests in export/kura.rs; one in tests/export/guards.rs):
a nearly full disk taking eight files only through the retry; a full disk
mid-job in batches of one keeping what it published and stopping
truthfully; 50 new directories and 120 seven-level paths on 32 and 40 MiB
pools, all exported; 40 set-id files on a pool with almost no metadata room,
some refused their mode, never durable without it at any commit; a finish on
a full pool committing and retrying; a failed finish answering its own
fault; 120 files in one batch committing by the call bound alone; `Unexpected` mapped, latched and stopping the job; `create` never
making a set-id file. `a_failed_finish_leaves_no_file` and the old full-disk
test were replaced (with the retry a finish on a full pool succeeds, and a
nearly full disk now ends in a record stop rather than file refusals).
Mutants: 24, by hand in a `git checkout-index` copy (the retry
removed or without its commit; reserving calls uncounted; `pace` ignoring
the call's count; a directory paced as one call; a directory's time, a
write or a finish's time neither counted nor retried; publish without its
first commit, with its mode able to commit and retry, keeping a file whose
mode was refused, ignoring the mode, or keeping only set-id bits; the
engine passing no mode; a refused undo not latching; loss checked before
damage; a damaged commit latching loss; a finish answering the unlink's
fault or keeping its file; `create` keeping set-id bits; a publish's later
calls uncounted; the retry not resetting the count; `remove` not paced; a
mode-less publish skipping the bound). 17 fail the tests. The 7 that pass:
five move a bound commit by a call or a few (`pace` without the call's
count, a directory paced as one call, a publish's later calls uncounted,
the retry not resetting the count, `remove` not paced), which the retry
makes invisible in every outcome, kept for exactness; a refused unlink
after a refused mode not latching (unreachable: the unlink draws on the
freeing margin the mode cannot take); and a commit answering `Damaged`
latching loss instead of damage (no test makes a commit find damage).

6K-4b review round 3 (spec PASS, verifier FAIL, quality BLOCK; fixed): an
overflowing job stopped instead of refusing file by file (I1), and set-id
files met a spurious `NoSpace` (D1/M4). I1: the destination's free space was
an estimate (free blocks less a share for metadata) that the pool's own rule
did not keep, so near full a batch took its record's room and the job
stopped `NoSpaceForRecord`. Now `sumi-kurafs` answers the room exactly
(`Pool::room`, `Room`: a binary search on the reservation rule itself,
counting what a keep shortened to four roots frees and leaving out what
the last commit holds; rulings 20, 22), the destination's free space is that
room with eight calls' metadata kept (`META_KEPT`) and `check_fits` keeps
the file's own two calls (`FILE_KEPT`); the engine keeps two records' room
out of the free space before each staging file, on FAT too (ruling 21); a
retry asks the pool to shorten its keep before its commit (`Pool::press_keep`,
ruling 23), since on a nearly full disk each commit's replaced metadata
otherwise waited 64 commits and took the room records needed; and a refused
call presses the kinds whose pending blocks would make it fit (ruling 22:
the kinds share the chunk places). D1/M4: `publish` set the mode after the
rename, and a refused mode unlinked the file, refused as `NoSpace`; now the
mode goes on the staging copy first, then the rename, each refused call
retried after a commit (ruling 19), so the name never exists without its
mode and no unlink is needed (the review's Damaged-vs-Lost minor on that
unlink is moot). Tried and dropped during the round: a chunk of headroom off
the free space (it refused files the commit makes room for on nearly full
disks), a second retry, and taking a refusal right after a commit as
lasting pressure (neither needed once the keep is shortened before the
retry). New tests (tests/export/kura.rs, 32 in all; three unit tests in
export/kura.rs; six in sumi-kurafs tests/space.rs; one in
tests/export/files.rs): with default batches, an empty 32 MiB disk with
48 files of 1 MiB and 20 of 4 MiB and a 256 MiB disk with 80 of 5 MiB each
exporting what fits and refusing the rest with no stop; 1000 tiny files
seven levels deep onto 32 MiB, all exported and the closing record
written; 300 set-id files on 32 MiB, flat and in new directories, all
exported with their modes; six disk and file sizes that each once stopped
for a record; the call bound committing exactly when the next calls would
pass it (a model of the count); a commit finding damage latching damage;
`publish` onto an existing name refused `Exists` and changing nothing; the
room exact, page for page, with dirty data and not dirty metadata, with
what a shortened keep frees, with the metadata asked kept, right after a
commit, and with emptied data chunks counted for metadata; and on FAT, every last-file size near the record-room boundary
refused alone with no stop. A sweep of 220 cases (10 disk sizes from 32 to
96 MiB, 11 file sizes from 10 KiB to 5 MiB, flat and two levels deep,
default batches) found no stop; it is not kept as a test (70 s).
Minors: dest.rs's `publish` doc; long lines in admit.rs and kura.rs;
K-E4's heading and the spec status line name the publish order; "6K-4
ruling 17" where ruling 17 meant 6K-4's; the readback caveat (it reads
through the destination's own pool and node cache) in K-E4's gaps; ruling
6's credit; the round labels. Mutants: 34, by hand in a `git checkout-index` copy (the room: ignoring
the metadata kept, what a shortened keep frees, what the commit holds, the
floor, or keeping the search's top; the free space as free blocks, without
`META_KEPT`, `check_fits` keeping eight calls, none, or never refusing for
room; the record room unchecked, or ignoring what is published, the batch,
the file's entry, the file, or the second record, or published entries
uncounted; no cross-kind pressure, emptied chunks giving no places, the
retry without shortening the keep, `press_keep` raising nothing, no retry;
the rename before the mode, no mode, publish over an existing name, the
mode or the rename without retry, `create` keeping set-id bits; the call
bound `>=`, ignoring the calls, a directory paced as one call, a commit
keeping the count, a damaged commit latching loss, the retry keeping the
count). 29 fail the tests (emptied chunks giving no places only after
`room_counts_emptied_chunks_for_every_kind` was added for it). The 5 that
pass: `META_KEPT` at 0 (a margin no case has shown needed, ruling 20),
`check_fits` keeping eight calls, none, or never refusing for room (the
engine's two-records check, which asks less room, decides first, so
`check_fits` refuses nothing it would let through), and the retry keeping
the count (moves a bound commit by a call, as in round 2). Built on
faa94e08; the coordinator rebased it onto 5ebc8296 (KuraFS 6M-2), and round
4 was rebased onto 934b0c7e (6G-R) before its work.

6K-4b review round 4 (verifier PASS, spec BLOCK, quality BLOCK; fixed;
rebased onto 934b0c7e first). The coordinator's direction: ordinary pools
must not change when they drop saved history. Round 3's cross-kind
pressure and `Pool::press_keep` are now opt-in (`Pool::give_history_for_room`,
an `Alloc` flag), and only `KuraDestination::open_in` opts in (ruling 24);
every other pool is pressed by R18 and the last resort alone, as at the base,
so the known serve failure `a_full_pool_answers_no_space_and_recovers` is
back (curing it on ordinary pools is the owner's call, raised separately).
`Pool::room` and `Alloc::settle` stay: they record and answer and decide no
allocation. Spec: K4 names the opt-in as its third case (the library does
not limit who opts in; one caller does), with `press_keep`, `freed` and the
tests in its Where and Checked by; the overclaims went (the spec's status
line, K-E2's body and K-E4's heading now say the record room is checked and
held in every case tried, and K-E2 names FAT's job-folder cluster that
`bytes_for(rec)` does not count); minors M1-M9 (6K-4 ruling 17 by name;
K-E2's test count 112; this plan's rebase note; K7's "`Normal` or
`Freeing`"; the 6K steps line; "6K-4 rulings 21 to 23"; K-E2's heading
amended by 6K-4b; the sweep not a kept test; a set-id staging copy left by
a failed publish's soft removal). Quality: the four room tests that count
pages exactly under `STAGE6` are gated by `stage6-fixtures` (`cargo test -p
sumi-kurafs --no-default-features --lib` passes, 367); the cross-kind check
counts only what a keep shortened to four roots frees (`keep_floor`, the
fourth-newest kept root's commit, set by `settle` at each commit and open,
the same floor as `Pool::room`); `freed` keeps the last ordinary chunk of a
metadata kind as free blocks, as `return_empty_chunks` keeps it; the batch's
record length is a running total (`Exec::batch_len`); the test-only
`Alloc::press` and `press_keep` are one. Verifier gaps: `META_KEPT` and
`FILE_KEPT` dropped (ruling 20: no case needed them; the 220-case sweep passes
without them); new tests for a damage report's record room on FAT (the
report staged past the room stopped the job), the room right after open,
blocks pending in the four newest roots left out of the room, metadata
pending release holding data's room, and the opt-in on both sides
(tests/alloc.rs: an ordinary pool not pressed, an opted-in pool pressed,
nothing for a call that would not fit with everything freed beyond R18,
nothing above the floor; tests/space.rs: `press_keep` a no-op on an
ordinary pool keeping every root, and shortening the keep once opted in).
Mutants: 34, by hand in a `git checkout-index` copy (the opt-in: the
destination not opting in, `press_keep` ignoring it or never pressing, the
cross-kind rule on every pool, every pool opted in; the floor and `freed`:
the pressure counting every pending block, commits setting no floor, open
not settling, the room counting every pending block, the last metadata
chunk as places, `freed` never flagging metadata, emptied chunks giving no
places; round 3's room, record-room, pressure, retry and publish mutants
again on the new code, the record room for a damage report, and the
batch's running total never growing or never reset). 33 fail the tests
(the running total never reset only after a debug assertion compares it
with the batch's sum on batches of up to 64 files). The one that passes:
`check_fits` never refusing for room (equivalent while the engine's
two-records check, which asks less room, runs first; kept as the
destination's own answer).


Exit with both destination formats independently readable and no incomplete
artifact advertised as a verified file.

### Rulings the owner has not yet seen (6K-4)

Made while building 6K-4; each is in the code and the tests, and each can
change. Since 2026-12-19 6K-4 ruling 17 is accepted by the owner, and 6K-4
rulings 21 to 23 are owner-accepted by default (the owner's standing instruction
"use the defaults for anything not answered"); the others are still unseen.

1. **Where the engine lives**: module `export` of `sumi-kurafs-serve`, not
   a crate of its own (kurafsd links serve; the pool source and 6K-5's
   sessions sit with serve's pool code).
2. **Names on the disk**: a job folder `<id>.KEX` in the target, staging
   `<n>.TMP` and records `<generation>.REC` in it, all 8.3 so a cut cannot
   leave half a name; the folder stays after the export with the last
   record, so a later run of the same job resumes. Staging is in the job
   folder and the rename crosses directories.
3. **Damaged files are left out unless the job is best effort**; then
   `<name>.partial` and `<name>.damage.txt`, numbered as a pair, unreadable
   bytes as zeros at their offsets.
4. **Collisions**: numbered `stem (n).ext` by default, skip as an option;
   an existing directory of the same name is merged into (files in it are
   never replaced); a source name equal to the job folder's gets a `_`.
5. **No space for a file refuses that file whole and the job goes on**; no
   space for the record stops the job (nothing more can be published).
6. **The probe refuses any disk holding a Kura pool** (a label or a GPT
   Kura partition), not only installation media, and every ambiguous table.
   (6K-4b keeps this for `FatDestination`; admission then asks whether the
   pool is a Kura export disk, 6K-4b ruling 1.)
7. **A dirty FAT volume whose copies agree** (and one with disk errors
   recorded) is checked read-only and never written. **Owner question
   (open): may recovery resume writing to such a dirty volume?** Until the
   owner rules, it does not: `execute` writes nothing to it and the message
   says to format it and export again. The engine cannot tell a volume a
   checker left clean, with agreeing copies, from one closed cleanly, so it
   opens such a volume for writing and a resumed job writes to it, after
   validating every file its record names (the cut tests resume this way).
   A volume a checker left with copies that disagree (`fsck_msdos`) is
   refused by the owner's ruling of 2026-12-19.
8. **The job never removes a file outside its own folder that an earlier
   run made** (changed after the 6K-4 verifier's review): a copy a checker
   left under its short name alone and half of a partial pair are left and
   reported (`Left`), since the user's own file can look the same, and the
   file is exported again under a numbered name. In its folder it removes
   only staging files its newest record identifies and its own older
   records; a staging file or record there that the record does not
   identify is left and reported too.
9. **A published file that changed or vanished** since its record is
   exported again (under a numbered name if its old name is taken).
10. **Source read errors are the file's outcome**, except a lost device,
    which stops the job.
11. **The private-data warning** counts private files (not readable by
    others, by mode along the path) and other owners' files, and notes an
    unprotected destination and coarse times.
12. **A record whose digest fails is not read**: the job then counts
    nothing on that disk and a rerun writes numbered copies.
13. **Staging numbers are reserved by the record** before they are used
    (the run's first record reserves the first batch's; each batch's record
    the next), so a cut never leaves a staging file the job cannot identify.
    Numbers are never reused; a folder holding a staging file numbered near
    99 999 999 ends the job with `StagingNumbersUsed`.
14. **A GPT signature beside a boot sector at byte 0 is ambiguous**: which
    one is current cannot be told, so the disk is refused, not guessed.
15. **Other owners are counted against the exporting account** (`Job::account`,
    given by 6K-5/6K-6), not the first file's owner.
16. **A record over 64 MiB stops the job** (`RecordTooLarge`, several
    hundred thousand files): split such an export into smaller jobs.
17. **Damage on the export disk is not its loss, but stops all writing**
    (after the second 6K-4 review): a file or directory there that does
    not read counts as not exported, is named (`LeftReason::Unreadable`)
    or refuses what goes into it (`Refusal::DamagedDirectory`), and
    validation and planning go on; but `sumi-fat` stops writing to a volume
    once it found damage (a FAT that lies about one chain may list used
    clusters as free), and the engine keeps that rule instead of reopening
    around it: `execute` writes nothing (`Stop::DestinationDamaged`; format
    the disk on another computer and export again). Damage is found only in
    what the job reads (the target path and listing, the job folder and its
    records, the target-tree directories it plans into or validates in, the
    files its record names, and short-name lookalikes it compares; a listing
    reads entries, not chains), so one broken lookalike or one broken
    directory in that tree blocks the whole export to that disk. This
    narrows the spec's "continue independent files after localized errors"
    to validation and planning, reading its "stop affected writes" as all
    writes, since on such a disk any write may land on a cluster the FAT
    wrongly lists as free. **Accepted by the owner, 2026-12-19.** 6K-4b
    keeps it for a Kura export disk.
18. **A published entry's staging name is not the job's any more**: once
    renamed, a file under that name is someone else's and is left.
19. **A whole-disk boot sector beside an MBR FAT32 partition that starts
    with a boot sector of its own is ambiguous**; boot code that only looks
    like an entry (nothing bootable behind it, at sector 0, or out of
    range) is not.
20. **A record's generation must match its file name**, or it is not read
    (left as `UnreadableRecord`).
21. **Readback goes through the same volume**: the spec's "flush, reopen
    and compare" reads each staged file back through the `sumi-fat` volume
    that wrote it (blk1 answers `BUSY` to a second open under 6J-5), so it
    proves what the device returns for what the writer believes it wrote,
    not an independent reopen. *Owner-accepted by default, 2026-12-19*
    (the owner's standing instruction "use the defaults for anything not
    answered").
22. **A cancel publishes what is staged first**: `Watch::should_stop`
    drops only the file being copied; the batch already staged is verified,
    recorded and published, a record reserving nothing is written and the
    disk is closed cleanly (`Stop::Cancelled`), so a rerun goes on.
    *Owner-accepted by default, 2026-12-19* (as 21).
23. **A record that cannot be made for a reason other than space or loss**
    (a full job folder) stops the job with `RecordNotWritten`, takes the
    unrecorded batch back and still closes the disk cleanly.
    *Owner-accepted by default, 2026-12-19* (as 21).

### Rulings the owner has not yet seen (6K-5)

Made while building 6K-5; each is in the code and the tests, and each can
change. The owner's own rulings used are Q8, Q15 and the 2026-12-19 FAT
ruling; none of the choices below is the owner's.

1. **Where admission and sessions live**: modules `export::admit` and
   `export::session` of `sumi-kurafs-serve`, not `kurafsd`: host-testable
   with fake devices, and kurafsd links serve; `kurafsd` gets them with
   6K-1 (the device) and 6K-6 (the wire).
2. **No wire request yet**: the consent in rescue is the console's
   affirmative confirmation (rescue runs without `privd`; physical console
   access is its authority, recovery spec "Entry and trust"), and its
   requests belong with 6K-6's menu and `kura copy-out`; adding ops now would
   fix their shape before the console (6J-6, 6J-7) exists.
3. **Only `/dev/blk1` is ever admitted** (Q8), and the pool's own node is
   refused first; both before anything is read. A pool served from `blk1`
   makes `blk1` the source.
4. **The pool's own disk is also known by content**: a Kura label carrying
   the source pool's UUID at block 0, the last block or any GPT partition's
   start is `SourceDisk`; any other Kura pool, installation media included,
   is refused as a Kura pool (6K-4's message names both), never opened to
   see which (6K-4b: opened read-only to see whether it is a Kura export
   disk, 6K-4b rulings 1, 3).
5. **Write rights come after the consent**: inspection uses a device
   without write rights; admission opens a second, write-enabled device
   (through an opener, ruling 17) and inspects it again, so another disk, a
   moved volume or a volume made dirty in between is `Changed` (or the
   refusal it now earns). A replug of the same disk with its identity
   sectors unchanged is not seen there: `sumi-blk` has no media
   generation (ruling 20). (Amended in the fix round: it first said a
   replug was always `Changed`.)
6. **What the identity is**: a BLAKE3 derive-key digest with a public
   context over node, size, layout, the volume's range, sector 0, sector 1
   when the volume does not start at byte 0 and the volume's boot sector,
   which `sumi-fat` never writes. A byte-identical copy of those sectors is
   the same disk.
7. **The alias** is the volume serial as `XXXX-XXXX`, with a line naming
   label, size, node and layout; it is not unique, and the digest binds.
8. **A consent lasts 120 s** (as `privd`'s approvals), binds the digest and
   the access, and must be admitted and its destination opened within that
   time; a consent dated after the clock's now is refused.
9. **A dirty volume (or one with disk errors) whose copies agree is admitted
   for checking only**; a write consent is refused (`CheckOnly`). A check
   consent on a writable disk gives a read-only session. Check-only follows
   the open owner question on whether recovery may resume writing to a
   dirty volume whose copies agree (6K-4: until answered it does not), and
   changes with the owner's answer.
10. **One destination per session**: the session ends when the
    destination is closed or dropped, and another export is admitted again.
11. **A write phase is the writes between two flushes**: the identity is
    read again (at most three sectors) before the first write after the
    open and after every flush; not before reads.
12. **Stale latches**: a changed identity, any `Gone` and a failed
    identity read each end the session for good, even if the device answers
    again; the engine sees the disk gone.
13. **A writing session whose disk became dirty between admission and open
    is stale** (`Changed`): someone else wrote it.
14. **One live session, bound to its owner**: a second is `Busy`; ending an
    open session keeps the disk busy until its destination goes (6K-6's
    `Watch` is to stop the run then, so the engine closes the disk
    cleanly); a connection's close ends its session; an admitted session
    past its consent expires.
15. **K-R2 now reads "never writes the pool"**: the plan's 6K overview
    asked for "never writes blk0"; the wider wording is deliberate, because
    the pool's own disk can be reached through another node (ruling 4), so
    the rule names the pool, not a node. As it stands today the rescue
    `kurafsd` may write only the admitted export disk, through a session;
    until 6K-1 it opens no second disk, so it still writes nothing. The
    writes to the pool already planned in rescue (6L-5's rewind, K-L3; the
    rescue menu's keep and discard of a trial, 6L-3 through 6J-7; rescue
    repair; 6M's reinstall) each amend K-R2 again when they land.

Fix round 1 (review of tree 20b8deb6) added these:

16. **One consent admits one session**: `Consent` is neither `Clone` nor
    `Copy`, and `admit` consumes it, so one confirmation within its 120 s
    cannot admit a second session; the spec gives write authority "only
    for the confirmed operation". Another export, or a retry after a
    refusal, needs a new confirmation.
17. **The writer is opened last**: `admit` takes an opener and calls it
    only after the consent's identity, age and access passed, and
    `Sessions::admit` checks `Busy` before that, so a wrong, old or
    check-only consent, or a busy disk, never opens a `WRITE` connection.
18. **A session holds the disk until its device drops**: a stale session's
    run may still hold the `Guarded` device (the driver's one writer), so
    `busy`, `end`, `connection_closed` and `expire` keep the slot until the
    device drops, tracked apart from the state.
19. **The open compares the digest, then lets the volume's open judge the
    rest**: `Session::open` reads only the identity sectors and relies on
    `FatDestination::open` (or `open_to_check`) to probe again and refuse
    a Kura pool, a disk whose volume moved, copies that disagree and, for
    writing, a dirty volume; every refusal there is `Stale` (`Changed`, or
    `Lost`/`Unconfirmed` for a device error), never a plain refusal, since
    admission opened that very volume. `SessionError::Refused` is gone.
    From inspection to the first write the volume is opened (its FAT
    read) three times instead of four: inspection, admission, the open.
20. **The media-generation gap is stated, not closed**: `sumi-blk` reports
    no media generation; inside a session a replug is `Gone` (6K-1's rule
    that a detach ends client connections), but between `inspect` and
    `admit` a same-disk replug with unchanged identity sectors is admitted.
    6K-1 is to add a driver-reported media generation or attach counter,
    bound into `Identity`; a test pins today's behaviour so that change
    must update it.
21. **The source pool's label is decoded, not matched**: `holds_pool` uses
    `Label::decode` (magic and seal), so bytes that merely look like a
    label with the source UUID are another Kura pool (`Volume(KuraPool)`),
    still refused; it also looks at a GPT Kura partition's last block.

### Rulings the owner has not yet seen (6K-4b)

Made while building 6K-4b; each is in the code and the tests, and each can
change. The owner's decisions used are Q8, Q15, 6K-4 ruling 17 (accepted
2026-12-19) and the default that exported files keep the source's owner,
mode and exact times (owner-accepted by default, 2026-12-19); ruling 6's
set-id rule is the coordinator's direction of 2026-12-20, not the owner's;
none of the other choices below is the owner's.

1. **A Kura export disk is told apart by its content, not a new field**: a
   pool holding exactly one live volume (a home being removed counts,
   though `Pool::volumes` hides it), a file volume `export`, with no system
   and no installation record or one naming no default system, trial or
   provisioning. Reason: it needs no on-disk format change or feature bit,
   and every pool Sumi installs or boots fails it (media holds `install`, a
   system disk holds `sys` and homes and is provisioned), so it is the most
   conservative rule that admits anything; "any pool that is neither the
   source nor media" would admit another machine's system disk. A pool that
   does not open is refused, as it cannot be told apart from media.
2. **Two layouts only**: the pool raw on the whole device, or the only
   partition of a GPT, of the Kura type and block-aligned. Reason: the
   pool's label and a GPT both claim the device's ends; a raw label beside
   a GPT backup header, a second partition, or a pool known by a backup
   label alone is ambiguous, and admission never guesses (6K-4 rulings 6,
   14).
3. **The rule is applied read-only before the writable open, and again
   after it**: `KuraDestination::open` opens the pool `ReadOnly` through a
   view that refuses writes, checks it, and only then opens it
   `ReadWrite`. Reason: a writable open may settle what the pool's last
   session left, which must never happen to media or a system disk.
4. **The job folder, staging names and records stay on Kura**, though a
   Kura rename is atomic in a commit, and **each flush is a commit**, the
   close the last; besides, **a changing call commits first at
   `kurafsd`'s bounds** (`DIRTY_COMMIT_BLOCKS`, 8 MiB, or `BATCH_OPS`, 64
   reserving pool calls, since the last commit, every reserving call
   counted), writers open or not, and **a call refused for room commits and
   retries once** (pool.rs "Space"; since review round 3 with the keep
   shortened first, ruling 23)
   (changed in review round 1: "nothing else commits" held one file of N
   bytes in memory until the flush; in review round 2: counting pace calls
   instead of reserving calls, without the retry, refused most files on
   small pools; review round 2's commit before a set-id file's publication
   went in review round 3 with the new publish order, ruling 19). Reason: one engine path and one set of restart
   rules for both formats; a pool snapshot per batch would need a second
   restart model and leave snapshots behind on the user's disk; the retry
   is the pool's own caller rule. Such a commit makes durable only what a
   cut on FAT may leave too (a staging file under a reserved number, an
   incomplete record, part of a batch's renames, or a verified staging copy
   with its mode inside a publish step), which K-E2's restart rules handle.
5. **What the export makes belongs to the account it was opened for**
   (`ExportOwner`, given by 6K-6), directories and the job folder 0700,
   records 0600; directories on the way to a file do not take the source
   directories' attributes. Reason: the job names files, not directories;
   a private default never widens access, and the exporting account can
   always read its own records.
6. **A damage report takes the file's owner with `mode & 0o666`**, and a
   kept mode includes the sticky bit and, **only for a complete file whose
   readback matched, the set-id bits**: every staging and partial copy is
   created without them (and `create` clears them whatever it is asked),
   and the engine publishes a complete file with its full mode
   (`publish`: the mode on the staging copy, then the rename, ruling 19).
   The set-id rule is the coordinator's direction of 2026-12-20 (review
   round 1), not an owner ruling; giving the mode in the publish step was
   a review-round-2 recommendation, and its order is ruling 19. Reason: a set-id bit grants the file's owner's or
   group's rights to whoever runs it; an incomplete or damaged copy is not
   the program its owner marked, so it must never carry that grant, even
   briefly or after a cut. The report is about that file and as private as
   it; it is text, never executable. The default says the mode is kept, so
   a verified file keeps it whole.
7. **Names are bytes, up to 255**; `map_name` changes only: each `/`,
   `\`, control character or invalid UTF-8 sequence to `_`; an empty name,
   `.` and `..` to underscores (one per character, at least one);
   `.versions` to `_.versions`; and a name over 255 bytes, cut by bytes at
   a character boundary keeping its extension. Reason: what Kura and its
   record refuse; everything else round-trips, so case-distinct names stay
   distinct.
8. **The private-data warning applies on Kura too**, with its own text.
   Reason: owners and modes protect only on a system that enforces them;
   the disk can be read anywhere.
9. **Damage latches on the destination pool** as on FAT (6K-4 ruling 17),
   and **a rename never replaces**. Reason: the same reason as 6K-4 ruling
   17; and the
   engine's rule that no file is replaced (6K-4 rulings 4, 8) must hold
   though Kura's own rename replaces.
10. **The identity digest binds the format** (one byte after the size), and
    a Kura identity's "boot sector" is its label's first sector. Reason: a
    consent given for a FAT volume must not admit a pool in the same place;
    Kura writes its label only when it formats the pool, so the identity is
    stable across an export.
11. **`open_kura` is a separate call and `SessionError::Format` refuses
    the other format**, reading nothing. Reason: the caller chooses by
    `Identity::format` and a wrong call cannot open the disk as the other
    format; a pool this build cannot write is `Stale(Changed)` at the open,
    as admission saw a writable-looking pool.
12. **The space estimate is the file's data blocks against the pool's
    data room** (`Pool::room`, ruling 20; replaced "the file's blocks and
    one more" against free blocks less the margin in review round 3,
    which counted metadata room as data room and let a batch take its
    record's room). Reason: the engine's estimate is a plan, and a file
    that does not fit is refused whole either way (6K-4 ruling 5); the
    plan must not promise what the pool's reservation rule refuses.
13. **Names on the disk that are not UTF-8 are listed lossily**: they take
    their lossy name in planning (so nothing is written over them) and are
    never matched by lookup. Reason: the engine works in `str`; taking the
    name is the conservative side.
14. **The "explicit destination authority" is the operator's K-E3
    consent**, given on the `describe` line that ends "files keep their
    owners and permissions", for a disk admitted under K-E4's content rule.
    Reason: that consent is already explicit, names this disk and session
    alone, is spent by one admission and is shown with the line saying what
    is kept; the content rule means no disk becomes such a destination by
    accident. Rejected: a separate keep-owners consent (a second question on
    the same disk and session that adds no information the first did not
    show, and an operator who declines it has no Kura destination to export
    to that keeps less), and keeping owners only for the exporting account's
    files (it would give other accounts' files to the exporting account on
    the disk, widening access, and lose the very attributes the default
    keeps).
15. **`NotEmpty`, `Busy` and `Invalid` from the destination pool are
    `DestFault::Unexpected`**, a new fault that stops the job as a loss
    does and latches. Reason: the export never makes a state that earns
    them, so they mean a bug or a pool changed under it; calling them
    `Lost` told the operator the disk was gone.
16. **A raw pool's range is its label's size**, not the device's. Reason:
    a pool may be smaller than its device; the window, the identity and the
    size shown must be the pool's.
17. **A Kura candidate's alias is its pool UUID's first four bytes**, shown
    in a FAT serial's form (`XXXX-XXXX`). Reason: the operator compares the
    alias against what another tool shows of the disk, and the UUID is the
    one name that tells Kura pools apart (the identity's volume label is
    the volume name, `export`, on every export disk); four bytes keep the
    line as short as FAT's, and the full UUID is in `Identity::pool` and
    bound by the digest, so the alias is never what admits a disk.
18. **A Kura candidate is always `Access::Write`**, never `CheckOnly`.
    Reason: FAT's `CheckOnly` exists for a dirty volume, which must not be
    written before a check; a Kura pool has no such state (an interrupted
    session is settled by its own open, which the read-only first look
    before the writable open guards, ruling 3), and a pool this build
    cannot write is `Stale(Changed)` at the open. A check consent still
    opens it read-only (`open_to_check`) when the operator asks for one.
19. **A set-id file's mode is set on its staging copy before the rename
    that names it** (review round 3; it replaced review round 2's commit,
    rename, mode, and unlink on a refused mode). Reason: the copy is
    complete and its readback matched when the engine asks to publish it,
    so the mode can go first; then neither call needs a guard against the
    other, each is retried after a commit like any call (the old order
    refused the mode on small pools where a commit would have made room:
    4 of 200 set-id files on 32 MiB), and the unlink path and its loss
    latch are gone. A commit or a cut between the two leaves a verified
    copy with its set-id bits under its staging name in the job folder;
    restart removes the staging file of every entry still staged (plan.rs
    `sort_staging`: it goes to the leftovers, which are removed), so it is
    never kept or named. The invariant is now: no staging copy has set-id
    bits but a complete, verified one in its publish step. Rejected: rename,
    then a mode with a "retry this file" answer or a room check (both keep
    a window where the file has its name without its mode, closed only by
    an uncommitted undo).
20. **The destination's free space is the pool's data room, asked of the
    pool's own reservation rule**: a new `sumi-kurafs` call,
    `Pool::room(vol, keep_meta)` (`Room { data, meta }`), which finds by
    binary search the most one `Normal` call could write with every
    kind's floor kept and `keep_meta` metadata blocks left, counting what a
    keep shortened under pressure would free; the destination asks it with
    no metadata kept (`room(vol, 0)`; the call's own metadata is counted),
    for its free space and for `check_fits` alike. Review round 3 kept
    metadata room besides (`META_KEPT`, eight calls, for the free space;
    `FILE_KEPT`, two, for `check_fits`); no test and no case of the
    220-case sweep needed either (mutants setting them to 0, or `check_fits`
    to any other room, survived, the engine's two-records check deciding
    first), so review round 4 dropped both rather than keep an unpinned
    margin. Reason: the free-block count includes free
    metadata blocks and the places the kinds share, so a check against it
    never refused anything; only the reservation rule knows its own
    floors (a SINGLE data write is refused when it would take the places
    the DUP or metadata floors keep), and a simple subtraction overestimated
    by whole chunks. Rejected: a fixed fraction of free blocks (wrong on
    every pool size), and a reserved file freed before each record (its
    blocks would stay pending for 64 commits).
21. **The engine keeps two records' room out of the free space before each
    staging file** (`Exec::leaves_record_room`: twice the record's header,
    every published entry, the batch's entries so far and this file's entry
    at its longest, `record::entry_bound`), on FAT too. Two, because a
    record is written before the one it replaces is removed (on Kura the
    removed one's blocks stay pending a while), and the closing record
    follows the last batch's at once; one record's room left the closing
    record refused on a sweep case. Reason: a batch that takes its own
    record's room is taken back whole and stops the job; refusing the one file that does not fit keeps the batch and
    goes on with smaller files, which is what FAT's users get from its
    exact cluster count. The bound for the file's own entry takes names at
    255 four-byte characters and a damage report, so it never undercounts.
    Rejected: shrinking a batch after its record is refused (the files are
    already staged and read back, and on Kura their freed blocks stay
    pending, so the record gains nothing at once).
22. **A pool that gives history for room presses across kinds**
    (`sumi-kurafs`, K4 and K7 amended; opt-in since review round 4, ruling
    24): a refused call that no rule pressed before raises the pressure of
    the kinds holding pending blocks when it would fit with what a keep
    shortened to four roots frees (`Alloc::freed` up to the fourth-newest
    kept root's commit, `keep_floor`, set at each commit and open: blocks
    pending in the four newest roots, which a shortening cannot free, count
    for nothing; a chunk whose every block is pending counted as places,
    but the last ordinary chunk of a metadata kind, which
    `return_empty_chunks` keeps; the rest as its kind's free blocks).
    Review round 3 counted every pending block (`freed(u64::MAX)`) and
    every chunk as places; round 4 narrowed both. Reason: the kinds share the
    unplaced chunk places, so a deleted SINGLE file's chunks can hold the
    room a DUP write needs, and metadata pending release the room file data
    needs, and R18 pressed only the kind that was short; the room
    (`Pool::room`) counts what a shortened keep frees, so the pool must
    shorten it when that is what a refusal needs. On an ordinary pool the
    same holding happens: the known host failure
    `tests::policy::a_full_pool_answers_no_space_and_recovers` of
    `sumi-kurafs-serve` passed with round 3's pool-wide rule and fails again
    with the opt-in; curing it on ordinary pools is the owner's decision,
    raised separately. Rejected: shortening the keep on every
    refusal (it would cost kept roots for transient refusals), and taking a
    refusal right after a commit as lasting (tried during the round; the
    destination's own request, ruling 23, made it unnecessary, so it was
    dropped to keep the change to R18 small).
23. **Before its retry commit the destination asks the pool to shorten its
    keep to four roots** (`Pool::press_keep`, a new `sumi-kurafs` call that
    raises the pressure the next commit acts on, as R18's refusal does; it
    does nothing on a pool that has not opted in, ruling 24).
    Reason: on a nearly full export disk nearly every call commits, and
    each commit's replaced metadata waited 64 commits (over 1000 blocks on
    36 MiB), taking the chunk places file data and records needed, so a
    disk that had taken every file stopped for its closing record. An
    export disk needs no history: restart validation reads its newest
    commit only, and the export is the one writer. Rejected: shortening
    the keep at every commit (no need while room is plenty), relying on
    ruling 22's pressure alone (a refusal that a commit cures raises none,
    so the keep never shortened), and a second retry (a sweep of 220 cases
    found none that needed it once the keep is shortened before the first).
24. **Giving history for room is opt-in, and only the export destination
    opts in** (`Pool::give_history_for_room`, called by
    `KuraDestination::open_in` once the pool passed the export-disk rule;
    an `Alloc` flag, `room_first`, that rulings 22 and 23 read): every other
    pool, the normal boot's `kurafsd` root, homes, service volumes and
    snapshots included, is pressed by R18 and the last resort alone, as
    before 6K-4b. This records the coordinator's direction of review round
    4 (2026-12-20), not an owner ruling: "ordinary pools must not change
    when they drop saved history". Reason: the keep is what a power cut, a
    rewind and a later backup fall back to (K4); a rule that drops it more
    often must not reach pools whose history someone reads, without the
    owner deciding so. The library does not limit who calls it (it cannot
    tell an export disk from another pool); the caller decides that its
    pool needs no history, and K4 names the one caller. `Pool::room` and
    `Alloc::settle` stay for every pool: they only record and answer
    (`settled` feeds `room_for`, `keep_floor` only an opted-in pool's
    pressure) and decide no allocation. Rejected: a pool format flag (the
    choice is the writer's, per open, not the disk's), and a separate pool
    type (the destination needs the whole engine).

### 6K-1 · The export disk (blk1)

6K-1 wires the second disk for export: the "*What 6K-1 must wire*" list in
the 6K-5 paragraph above. It is split in two increments. **6K-1a** (this
one) is the driver, the configuration and the boot; **6K-1b** is
`kurafsd`'s side: an `ExportDisk` (`sumi_fat::Device` over `BlkDisk`, each
`DiskError` onto its `DeviceError`, a closed channel `Gone`), `inspect`
without `WRITE` and `admit` through an opener that takes `WRITE` only after
the consent, `Context` from the mounted pool, the generation bound into
`Identity` (which narrows the replug gap of 6K-5 ruling 20 and updates the
test `gap_a_same_disk_change_before_admission_is_not_seen`, split in 6K-1b
into `a_replug_between_inspection_and_admission_is_changed` and
`gap_a_swap_the_driver_does_not_see_is_not_seen`), the owner keys,
`Sessions::connection_closed` and `Sessions::expire` from the clock, and a
start-time `GetInfo` probe with its log line. 6K-6 still owns the wire
requests, the console's confirmation and `Watch`.

6K-1a built:

- **The binding.** `drivers.conf` and `drivers-arm.conf` gain
  `[driver virtio-blk1]`: `pci:1af4:1042@00:08.0`, the same program and
  limits as the system disk's, `args = end-on-change`, publishing
  `/dev/blk1`. The x86 system disk is now named by address too
  (`@00:03.0`), and `check_drivers` refuses an id-only selector beside an
  addressed one of the same ids, so the export disk can never be found
  first and published as `/dev/blk0`. `Key::allowed` lets drivers take
  `args` (D1). xtask attaches the export disk only in the `rescue-export`
  boot (`qemu::attach_export_disk`, drive `disk1`, slot 8 on both guests;
  `qemu::fresh_export_image`: 64 MiB of zeros, written again at each run,
  the only way to make an `ExportImage`).
- **K10.** `EXPORT_DISK` (`/dev/blk1`): `check_raw_disk` keeps it, any path
  below it and any path holding it out of every view but the rescue stage's
  `kurafsd`'s exact keep; `rescued`'s `touches_raw_disk` refuses it too.
- **K-R3 amendment.** The rescue `kurafsd` keeps `/dev/blk1` only with
  `ns_optional` naming it, and its `ns_optional` names nothing else;
  rescue.conf: `ns = /boot /dev/blk0 /dev/blk1 /dev/rtc0`,
  `ns_optional = /dev/blk1`.
- **The medium (D17).** `GetInfo` gains `generation` (`Info::generation`,
  a `u64` after `read_only`). The driver reports the monotonic clock at
  bring-up for every disk; with `end-on-change` it watches
  `config_generation` (the configuration vector shares the queue's MSI-X
  vector), and on a change reads the size again, moves the generation to
  `max(previous + 1, now)` and ends every client (`Blk::medium_changed`):
  requests still waiting when the change is seen dropped, never sent (those
  already in the device complete on the changed medium: see Gaps); objects unpinned
  once the device is done; connections closed. The log line no longer
  names the disk (`N sectors of 512 bytes`, plus `; clients end on a
  medium change` with the argument): its tag does.
- **`devd`'s stop wait.** `devd` waits for its drivers' 2 s each and 1 more.
  That was already short on ARM (four drivers, 9 s, against 7) and with
  `gpu.conf` on x86; with the export disk the most is ARM's six with the
  GPU, 13 s. `stop_wait = 13` in services.conf and the test configurations
  login, kura, desktop and arm-boot-services; `devd_covers_its_drivers` now
  reads both architectures' files with and without `gpu.conf`. Its reserve
  still covers the drivers' (ARM's six: 1440 frames and 2.875 MiB beside
  its own 512 frames and 1 MiB, of 2048 and 4 MiB).
- **Boots.** The `rescue-export` boot (queued, not run): the no-pool disk
  with an export disk; both disks bound, the rescue `kurafsd` starting with
  `/dev/blk1` and no keep wait, then `block_resize disk1 96M` and
  `virtio-blk1  medium changed: 196608 sectors; 0 clients ended`. The
  no-pool and no-accounts boots accept the keep wait's line and get 5 s
  more.

*Rulings and choices the owner has not seen (6K-1a)*. The coordinator took
the design's choices at their defaults except choice 4, which its direction
of 2026-12-20 replaced (item 4 below); only Q8 is the owner's.

1. **blk0 named by address, and the selector rule** (above): ordering can
   never turn the export disk into the system disk. Rejected: leaving blk0
   matched by ids alone and relying on `devd`'s order (the first function
   found wins, so a change of slots or of enumeration order would publish
   the export disk as `/dev/blk0`), and having `devd` refuse a blk0 off
   slot 3 (a rule in code for what one selector says in the configuration).
2. **blk1 bound in every start, kept only in rescue**: K10 makes the node
   unreachable outside the rescue `kurafsd`. Rejected: binding blk1 only in
   rescue, which needs `devd` to know the stages (it reads one drivers.conf
   at its start and has none).
3. **`ns_optional`, at 5 s when no export disk is attached**: the simplest
   honest option. Owner question: is a rescue start 5 s longer acceptable?
   A `devd` "done matching" signal would end the wait early; not built.
4. **End-on-change for the export disk alone**: the coordinator's direction
   of 2026-12-20 (question 2 of the 6K-1 design), not an owner ruling (and
   not owner ruling Q2 of 2026-12-19). It overrides the design's default
   choice 4, which applied the rule to every disk. A per-driver argument
   that only `virtio-blk1`'s section gives, so the system disk's driver
   behaves exactly as before (it never reads the configuration after
   bring-up); an increment does not change the system pool's behaviour on a
   default. The generation is reported for both. Rejected (the overridden
   default): one rule for every disk, so a system-disk resize (a VM only)
   would end the storage service's connections.
5. **Generation = the clock at bring-up, then `max(previous + 1, now)`**:
   grows within a boot across driver restarts, no randomness; compared for
   equality only. Rejected: a random value (no order, and a repeat is
   possible however unlikely) and a persistent counter (the driver has no
   storage, and the system disk's pool is the one place it could keep one).
6. **The generation goes into the digest through a provided
   `sumi_fat::Device` method** (6K-1b): the consent binds it, admit.rs
   barely changes, and the opener's own device reports it.
7. **The adapter lives in `kurafsd`** (6K-1b), away from 6K-4b's files.
8. **The driver's line drops `blk0:`**: the tag names the disk; earlier
   runs' lines still match the boots' text. Rejected: keeping the prefix by
   passing the node name to the driver as an argument (a second argument
   to check for one word of a log line).
9. **A start-time `GetInfo` probe and its line in rescue** (6K-1b): the only
   guest-visible proof until 6K-6.

*The rescue write window.* 6K-1a does not depend on it. It writes nothing:
`/dev/blk0` stays opened without `WRITE` behind `ReadOnlyDisk` and the pool
read-only (K-R2), and nothing opens `/dev/blk1`. 6K-1b adds a `WRITE`
opener for the export disk that nothing calls before 6K-6. Writing to the
export disk through an export session rests on owner ruling Q8; K-R2's
wording "never writes the pool" (rather than "never writes blk0") is 6K-5
ruling 15, which the owner has not seen. The open question is whether
rescue may write the pool (6J-7 ruling 1), which 6K-1 neither needs nor
forecloses. Q15's installation media will come on blk1 too; the question
applies to 6M's reinstall, not here.

*Merge note (phase 11).* Commit cb606ec6 (claude/phase11-net, not on this
branch) adds `[driver virtio-net]` to drivers.conf (`stop_wait = 1`, x86
slot 7). Since it lives in drivers.conf, `devd_covers_its_drivers`' x86
`need == 9` becomes 10, and x86 with the GPU needs 2 × 5 + 1 + 1 = 12,
still under 13. cb606ec6 also sets `devd` `stop_wait = 8` in services.conf,
login.conf, kura.conf and desktop.conf, asserts 8 in the test, and writes
"8 since phase 11" and "the ARM boot keeps 7" into the shutdown spec: on
merge every one of these resolves to 13 (the shutdown spec's worst case
with 13 is 58 s of waits, about 81 s). Slot 7 stays clear of the export
disk's 8. Its driver's reserve also adds to `devd`'s: on x86 with the GPU
and the network driver, `devd`'s own 512 frames and 1 MiB plus its
drivers' come to 4.125 MiB, over the 4 MiB it reserves. 6K-1b's
`devd_reserve_covers_its_drivers` (sumi-config) checks that sum for both
architectures with and without `gpu.conf`, and fails on that merge until
`devd`'s `reserve_kernel_bytes` grows (or a driver's shrinks).

*Gaps (6K-1a).* No guest run: the `rescue-export` boot is written and
queued, and the no-pool and no-accounts boots have not run with the extra
5 s. The driver's register path (`watch_medium`, the configuration vector,
the clock) runs in no host test; `sumi-blk`'s logic does. Only requests
waiting when a change is seen are dropped: requests already in the device,
or sent between the `config_generation` read and the notify, reach the
changed medium. At bring-up `set_up` reads `config_generation` after
`capacity`, so a change between the two reads is never seen. Replug cases
virtio-blk never signals stay unseen: a backing file swapped at the same
size (`blockdev-reopen`, a mirror pivot), `drive_del` (later requests fail
with `Io`, no change), a copy written over the image by the host; and
there is no PCI hotplug (`devd` enumerates once). The generation is not yet
bound into `Identity`, so the replug gap of 6K-5 ruling 20 stands until
6K-1b. The 5 s keep wait on every rescue without an export disk (choice 3).
Every start without an export disk logs `devd  virtio-blk1: pci 1af4:1042
not found`; boot-log fixtures and screenshots that list `devd`'s lines must
allow it.

*Left for 6K-1b*, besides the list at the top of this section:

- a boot whose rescue mounts a pool, which an export needs
  (`rescue-export` uses the no-pool disk);
- the `rescue: no export disk` line in the no-pool and no-accounts
  scripts;
- the bring-up race: read `config_generation` before `capacity` and again
  after, until they agree;
- driver arguments validated by `sumi-config` (only `end-on-change`, and
  only on a `virtio-blk` driver);
- two id-only selectors of the same ids refused too, or the doc claim
  narrowed to "beside an addressed one";
- `fresh_export_image` removing the old file and creating with
  `create_new` (no symlink followed);
- a test for the rescue `kurafsd` keeping `/dev/blk1/x` without
  `ns_optional` (the verifier's mutant M7 at sumi-config lib.rs:2100
  survived);
- a test pinning `EXPORT_KEEP_WAIT_S` in the two boots' timeouts (X5
  survived);
- a `devd` reserve-sum test over both architectures, with and without
  gpu.conf;
- the export-image test: no 64 MiB read, and no temporary directory left
  behind.

### 6K-1b · The export disk in the rescue `kurafsd`

6K-1b built, over 6K-1a (commit 0b5da6ee):

- **The device.** `kurafsd`'s `export.rs`: `ExportDisk`, a
  `sumi_fat::Device` over `BlkDisk`, each `DiskError` onto the
  `DeviceError` of the same name (a request timed out or a connection the
  driver closed is `Gone`), reporting the generation `GetInfo` gave at the
  open (`BlkDisk::generation`). `sumi_fat::Device` gains a provided
  `generation()` (default `None`), forwarded by `&mut D`, `Guarded` and
  the FAT window; `identity_digest` hashes it, tagged (none, or a value).
- **Inspection and admission.** `Export` holds the `Sessions` for the pool
  rescue mounted: `context()` is `/dev/blk0` and the mounted pool's UUID
  (`Served::with_export`, from the mount). `inspect` opens `/dev/blk1` with
  no flag and no retry (the one try waits up to `OPEN_REPLY_NS` for its
  reply) and closes it when `export::inspect` returns; `admit` goes through
  `Sessions::admit` with an opener that asks for `WRITE`, retrying `BUSY`,
  `NOT_FOUND` and `UNAVAILABLE` for 2 s (`ADMIT_RETRY_NS`), so the writer
  is opened only after the busy check and the consent. The opener names
  `/dev/blk1` itself (`open_export`, over `blk::open_node`, `open_blk0`'s
  retries for any node, with the export disk's reply floor, choice 11); an open refused `NOT_FOUND` or
  `UNAVAILABLE` is `Gone`, any other `Io`.
- **Owners and the clock.** The owner is the server's connection id;
  `Served::closed` calls `connection_closed`; `serve_plain` waits until
  `Served::deadline` (the admitted session's consent end,
  `Sessions::deadline`) and then calls `expire` with `clock_get`, through a
  `Clocked` trait in serve.rs (conn.rs is untouched).
- **The probe.** `serve_rescue` runs it after the mount, pool or not: the
  export disk opened once without `WRITE` and no retry (the one try waits
  up to `OPEN_REPLY_NS` for its reply), its size asked, closed; `rescue:
  export disk /dev/blk1, N sectors`, `rescue: no export disk`, `rescue: no
  export disk (its driver is gone)`, `… not opened: status S` or `… not
  usable: E`.
- **The gap test, split.** 6K-5 ruling 20's replug gap is narrowed, not
  closed: a medium change the driver signals is now seen, one it does not
  signal is not. `a_replug_between_inspection_and_admission_is_changed`
  (the generation moved: `Changed`), `gap_a_swap_the_driver_does_not_see_is_not_seen`
  (equal generations: admitted, the gap that stays) and
  `the_generation_is_part_of_the_identity`.
- **6K-1a's code items.** The bring-up keeps the `config_generation` its
  `capacity` read settled at (`capacity` returns both), so a change just
  after it is seen; `check_drivers` takes a driver's `args` only as exactly
  `end-on-change` and only on `/boot/bin/virtio-blk`, and refuses two
  drivers matching the same ids alone (D1 as written now holds);
  `fresh_export_image` removes the old file and creates with `create_new`;
  the M7 test (`/dev/blk1/x` as a plain `ns` path); X5 (`rescue_timeout`:
  the keep wait's seconds come from the script waiting for `rescue: no
  export disk`); `devd_reserve_covers_its_drivers`; the export-image test
  reads 8 KiB, not 64 MiB, and removes its directory however it ends.
- **Boots (queued, not run).** `rescue-export-pool`: the no-accounts disk
  with a fresh export disk, so the rescue mounts a pool and its probe finds
  the export disk. The no-pool and no-accounts scripts wait for `rescue: no
  export disk`; `rescue-export` waits for the probe's size line before the
  resize and fails on `no export disk`.

*Choices the owner has not seen (6K-1b)*, taken by the implementer:

1. **The owner is the connection id.** It is never reused within a run and
   a closed connection ends its session. Rejected: the caller's uid (every
   rescue program acts as the one rescue identity, so it tells no one
   apart).
2. **The monotonic clock (`clock_get`) for consents and expiry.** The
   deadline is then a `port_wait` deadline as it is. Rejected: the wall
   clock (it can jump, and rescue may not have read it).
3. **Inspection does not retry; admission retries for 2 s.** The driver may
   not yet have seen the inspection's connection close, and `sumi-blk`
   admits a writer alone. Every open still waits for its reply (round 2,
   below). Rejected: no retry (a spurious `Busy` after every inspection).
4. **`NOT_FOUND` and `UNAVAILABLE` are `Gone`, other refusals `Io`.**
   `UNAVAILABLE` is a dead mount: the driver left. Rejected: all `Io`
   (the operator would read "error" for "no disk").
5. **The probe runs in every rescue, pool or not.** The no-pool boots then
   show blk1 wired too. It reads no sector. Rejected: probing only with a
   pool.
6. **Expiry by waking `serve_plain` at the deadline**, a trait in serve.rs.
   Rejected: a kernel timer and port key, as the normal loop's cadence
   (more machinery for one deadline), and expiring only at the next
   admission (`Sessions::admit` does that already, but an admitted
   session would hold the disk until then).
7. **The generation tagged in the digest, the context kept `v1`.**
   Digests are never stored (a consent lives 120 s in memory), so no
   earlier digest needs to match. Rejected: a `v2` context (it would mark
   a format change no reader can see).
8. **Two id-only selectors refused** rather than D1 narrowed: the rule then
   holds for every selector pair. **Driver arguments** are refused at the
   section's line (no `KeyLines` field for `args`). Rejected: a new
   `KeyLines` field (every constructor changes for one error's line).
9. **`fresh_export_image` removes, then `create_new`s**: a link at the name
   is removed, never followed. Rejected: `O_NOFOLLOW` (Unix-only flag
   handling for what removal does portably).
10. **The `rescue-export-pool` boot uses the no-accounts disk**: the one
    queued way into rescue on a pool. Rejected: the Shift path (a typed key
    at the right moment, harder to make reliable).
11. **The reply floor is the export disk's alone; `/dev/blk0`'s open is
    unchanged** (round 3). `open_retrying` takes a reply floor:
    `EXPORT_REPLY_FLOOR_NS` (`OPEN_REPLY_NS`, 5 s) for inspection, the probe
    and admission, `BLK0_REPLY_FLOOR_NS` (0) for `open_blk0`, whose every
    try's reply deadline stays the window's end, as at base (pinned by
    `the_blk0_open_waits_for_replies_until_the_window_ends`). Reason: an
    increment does not change the system pool's behaviour by default; the
    normal start (`open_disk_pool`) and rescue (`mount_rescue`) both open
    blk0, and with `decide::transient` retrying a timed-out open
    `OPEN_TRIES` (5) times, round 2's floor for every open grew the worst
    start from about 26.5 s to about 51.5 s. Rejected: the floor for every
    open (round 2's form, that growth); the floor capped at the window's end
    (no floor at all for a window of 0, the blocker again). blk0's shape (a
    late retry gets only what is left of the window to be answered, and
    times out if `nsd` is slower) is old and known, and has never been seen
    to fail.

*The rescue write window.* The open question is 6J-7 ruling 1's: may
rescue write the pool? 6K-1b does not depend on it. It writes nothing:
`/dev/blk0` stays opened without `WRITE` behind `ReadOnlyDisk`, the pool
read-only (K-R2), and nothing of the export opens or wraps it. The export
disk's `WRITE` opener is reached only from the tests until 6K-6 wires the
requests; writing to the export disk through an export session rests on
owner ruling Q8. K-R2's wording "never writes the pool" (rather than
"never writes blk0") is 6K-5 ruling 15, which the owner has not seen.

*Mutants (6K-1b).* 30 by hand (the digest, the forwarding of the
generation, `Sessions::deadline`, `export.rs`'s flags, waits, context,
error mapping, owners and probe, `Served`'s wiring, `BlkDisk`'s
generation, the driver-argument and selector rules, the export image,
`rescue_timeout` and the boots' lines): all fail a test, the FAT window's
forwarding only after `a_window_and_a_guard_report_the_disks_generation`
was added. `serve_plain`'s `Clocked` and the driver's bring-up generation
run in no host test.

*Round 2 (6K-1b review).* The blocker: inspection and the probe opened
`/dev/blk1` with a wait of 0, which `open_node` also used as the deadline
for `nsd`'s reply; `nsd` answers from another process and a wait with a
past deadline checks once and times out, so every rescue start would have
logged `not opened: status -9` (the no-pool and no-accounts boots, which
wait for `rescue: no export disk`, would have timed out). Fixed by
separating the retry window from the reply deadline: `blk::open_retrying`
(host-tested over a fake `nsd` whose reply comes after the try starts)
gives each try until the window's end or `OPEN_REPLY_NS` (5 s,
`BLK_REQUEST_NS`) from the try, whichever is later; inspection and the
probe have no retry window (`INSPECT_RETRY_NS`), admission 2 s
(`ADMIT_RETRY_NS`). In round 2 that floor applied to `open_blk0` too; round
3 kept blk0's open as at base (choice 11). Also: `BlkDisk::open_typed` (a driver gone at `GetInfo` is
`Gone`, not `Io`); per-item dead-code allows; the clock named (monotonic,
`clock_get`) on admission and expiry; the probe line says `no export disk
(its driver is gone)` for `UNAVAILABLE`, as `open_error` calls it `Gone`;
the probe test counts reads (none); `check_drivers`' error names the
driver, its args and program; the reserve test reads
`user/testconf/services.conf` too; the no-accounts replay cut by content;
the rescue pool's `ReadOnlyDisk` refuses nothing across inspection and
admission (checked). Mutants of round 2: 15 by hand (the reply deadline
as the window's end alone or the try's bound alone, `OPEN_REPLY_NS` 0 or
1, each retried status dropped, the retry condition looser or stricter,
no sleep, no window, the `GetInfo` error kinds, the typed open dropped,
the probe's `UNAVAILABLE` line dropped, inspection with admission's
window), all 15 failing a test.

*Round 3 (6K-1b review).* Choice 11 (blk0's open as at base, the floor
the export disk's alone); `open_error`'s doc names a timed-out open as
`Io`; the stall bounds above; `inspection_tries_once_and_admission_for_two_seconds`
(one try on `NOT_FOUND`, `UNAVAILABLE` or `BUSY` for inspection, 40 for
admission); `open_typed` allowed dead in the host binary; the
services.conf comment rewrapped. Mutants of round 3: round 2's 15 on the new code and 7
more (blk0's floor `OPEN_REPLY_NS` or 1, the export floor 0, the helper
ignoring its floor or adding it to the window's end, `INSPECT_RETRY_NS` one
retry long, `ADMIT_RETRY_NS` 1 s), all 22 failing a test (`sleep(0)` by
hanging the fake clock's loop). `open_blk0` passing the export floor would
be seen by no host test: it is Sumi-only.

*Gaps (6K-1b).* No guest run: the queued boots see only the probe;
`export.rs` runs on the host over a fake driver. The driver's register
path (the bring-up generation included) runs in no host test. A change the
driver does not see (a same-size backing swap, a disk changed elsewhere
and put back without a signal) with its identity sectors unchanged is still
admitted (pinned). Admission's 2 s retry also waits for a disk that is not
there before `Gone`, and it runs on the rescue loop's one thread (6K-6
calls it), so it stalls that loop: a disk that stays `BUSY` for 2 s of
retries; a hung `nsd` or driver for up to about 7 s (the last try's 5 s
reply wait past the window), plus the open's `GetInfo` and attach requests
(5 s each). Inspection alone can wait up to 5 s for its open's reply. The
export wiring is dead code in the guest until 6K-6 (per-item
`allow(dead_code)` outside tests). `serve_plain`'s clock wake,
`probe_export` and `open_export` are Sumi-only and run in no host test
(nor `open_blk0`'s use of `BLK0_REPLY_FLOOR_NS`; the helper and the
constant are host-tested). 6K-6 still owns the wire requests, the
console's confirmation and `Watch`.

### 6K-6 · The export in the recovery console

6K-6 gives the export (6K-4, 6K-4b) and its admission (6K-5, 6K-1b) to the
recovery console: the wire requests, the console's confirmation, the run
with its `Watch`, the menu and `kura copy-out`. Its scope was spread over
the earlier sections; these are the sources:

- 6K-1's "*What 6K-1 must wire*" (above, ~2452): "6K-6 adds the wire
  requests (inspect, consent, run, end; …), the console's confirmation and
  a `Watch` that stops the run when the owner goes".
- 6K-5 rulings 2 (no wire request before the console exists; the consent
  in rescue is the console's affirmative confirmation), 14 (one live
  session, bound to its owner) and 18 (a session holds the disk until its
  device drops).
- 6K-4b's gaps (~2650: 6K-6 picks `open` or `open_kura` by
  `Identity::format` and gives the `ExportOwner`) and ruling 5 (~3157:
  what the export makes belongs to the account it was opened for).
- 6L-4 and 6J-7 (~4744): the rewind preview's export offer, disabled
  until 6K-6.
- `sumi-kurafs-serve` export.rs's module docs (6K-6 shows the plan and
  the private-data warning, `Warnings::text`, before it asks to go on) and
  `Stop`, `Left` and `Refusal`'s sentences; `sumi-rescue` menu.rs (export
  "Not available in this version.").
- Owner ruling 20 of 2026-12-19: the passwordless console reads only what
  is open to everyone.

The design (side-session note `kurafs-6k6-design.md`, approved by the
coordinator 2026-12-20) splits it in four:

- **6K-6a: the wire and the plan** (this section, below). Nothing is
  run: `prepare` reads only.
- **6K-6b: the run**: Run, Poll and Cancel on the same connection, a
  worker over a second read-only pool, the `Watch` (the owner gone or
  Cancel stops it), the round-3 minors of 6K-1b.
- **6K-6c: the menu flow** in `sumi-rescue` and the `rescue` program:
  the disk's line and its confirmation, the folder, the plan and its
  warnings, then the run.
- **6K-6d: `kura copy-out`** in the recovery shell, the queued boots and
  the FAT image for them; the docs that close K-R5's amendment.

Owner questions sent with the design (open; each is built on its
default and recorded below as a choice the owner has not seen): **Q1**
may the recovery export copy files not every account may read, and with
what extra confirmation (default: no, public files only)? **Q2** accept
the K-R4/K-R5 amendment, that the passwordless console may write the
admitted export disk through a confirmed session (the consequence of Q8
and 6K-5 ruling 2)? **Q3** a dirty FAT export disk with agreeing copies:
Cancel only (default), or "check an earlier export"? **Q4** a derived
job id, so the same export resumes on rerun? None of them needs rescue
to write the pool; the rescue write window (6J-7 ruling 1) does not
touch 6K-6.

#### 6K-6a · The wire and the plan

6K-6a built, over 6K-1b (commit 5d8811ff):

- **The wire.** `sumi_proto::kura::rescue::export`: one ordinal,
  `EXPORT` (0x112B), with a tagged request (`ExportAsk`: `Inspect`,
  `Admit { digest, access }`, `Plan { target, best_effort,
  skip_collisions }`, `End`) and a tagged answer (`ExportAnswer`:
  `Candidate(CandidateView)`, `NoDisk`, `Refused { reason, text }`,
  `Admitted`, `Planned(PlanView)`, `Ended`). Every text is bounded and
  single-line but the plan's (`TEXT_MAX`, lines allowed); a target is a
  relative folder (`target_parts`: no empty, `.`, `..` or control
  character component, at most `TARGET_MAX` bytes; empty is the disk's
  top). The reply fits `EXPORT_MAX`. Refusal classes: `Disk`, `Changed`,
  `Busy`, `Order`, `Stale`, `Source`, `Stopped`.
- **The steps** (`kurafsd` `export::wire`, over 6K-1b's `Export`). On a
  tree connection of the rescue `kurafsd` (`Served::export_request`,
  after the menu's requests and before the read-only confinement; with
  no export wiring or no pool mounted every request is `ACCESS_DENIED`,
  a request with a handle `BAD_MESSAGE`, on a node connection
  `UNSUPPORTED`): `Inspect` looks at the disk without `WRITE` and keeps
  the candidate for that connection; `Admit` takes the digest shown back
  and builds the consent then (`Consent::confirmed`, on the monotonic
  clock) only for the candidate that connection was shown, which is
  spent either way; the connection becomes the session's owner. `Plan`
  needs that connection's admitted session and nothing planned yet: it
  selects the connection's folder with `select_public`, opens the one
  destination by the disk's format (FAT32: `Session::open` in the pool's
  zone; Kura: `Session::open_kura_at`, owned by the console's identity)
  and runs `prepare`; the plan, its job and its destination are kept for
  6K-6b. `End` drops them (the device with them) and ends the session.
  Any other order is `Order`; another connection can neither plan on the
  session nor end it; a closed connection drops what it held.
- **`select_public`** (`export::source`): `select`'s walk keeping only
  what everyone may read: the folder itself must be listable and
  searchable by others (`o+rx`) or it is skipped whole; below it a
  directory not `o+rx` and a file not `o+r` are skipped as
  `SkipReason::Private`, by path, and never listed.
- **The job id** (`export::job_id`): BLAKE3 derive-key with the public
  context `org.sumi.kurafs.export.job.v1` over the source pool, its
  commit, the folder's volume and object, and the target's names
  (length-prefixed); the first 16 bytes. The options are left out, so
  toggling best effort still resumes the same job.
- **The plan's view** (`wire::plan_view`): counts (files, bytes, free,
  kept, lost, refused, renamed, private, other skips, left), the warnings'
  flags, and a text: the summary, up to 20 lines of each list (refused
  files with their reason, private paths, entries left on the disk), the
  engine's warning (`Warnings::text`) and the damage line, cut at
  `TEXT_MAX` with `…`.
- **Serve additions.** `Stop::message` (the console's sentence for each
  stop); `Session::open_kura_at(ours, now, wall)`: the consent judged on
  its clock, the Kura pool's changes dated on the wall clock (in
  `kurafsd` the consent's clock is the monotonic one, 6K-1b choice 2).
- **The zone** (`rescue::pool_zone`): the `timezone` of the pool's own
  `/etc/console.conf` (`sumi_config::console::load`), else UTC.

*Choices the owner has not seen (6K-6a)*, taken by the implementer on
the design's defaults, as the coordinator directed:

1. **Public files only** (owner question Q1, open). Owner ruling 20 lets
   the passwordless console read only what is open to everyone, so it
   exports only that; private files and folders are counted and listed
   in the plan as left out. With this default most home folders (0700)
   cannot be exported from the console. Rejected: everything `kurafsd`
   can read (it would break ruling 20, and the console's notice would
   say less than it does); private files behind an extra phrase (an
   owner decision).
2. **The K-R4/K-R5 amendment** (Q2, open): the console's one write is to
   the admitted export disk, through `kurafsd`'s session after the
   console's confirmation; it reaches no raw device. 6K-6a writes
   nothing to the pool, and to the export disk only what opening a Kura
   export disk at `Plan` settles of its last session, before the plan is
   shown ("What 6K-6a writes", below); the amendment is recorded in K-R4
   and K-R5 as proposed, and takes effect once the owner accepts Q2 and
   the console sends it (6K-6c).
3. **Cancel only for a check-only disk** (Q3, open; 6K-5 ruling 9):
   `Admit` with `Check` is refused (`Disk`, "check it on another
   computer"). Checking an earlier export needs that job's id; with
   derived ids it could be offered later.
4. **A derived job id** (Q4, open), so rerunning the same export resumes
   it. Rejected: a random id (a rerun would duplicate as `name (1)`).
5. **One ordinal with tagged requests, on the exported folder's
   connection.** The folder is the connection's node, opened through the
   tree as the console (so every directory on the way was searched for
   it); `Plan` names no path. Rejected: a `kura.maintenance`-style op
   set (for use outside rescue, which the export never has); a path in
   `Plan` (a second lookup and a second place to check).
6. **The consent is built at `Admit` from the echoed digest.** Rejected:
   a token minted at `Inspect` (state and no authority: the digest
   binds, and admission reads the disk again).
7. **The candidate is spent by any `Admit`**, refused or not: another
   confirmation needs another look.
8. **A failed open or a stopped plan ends the session** (the disk is let
   go; one destination per session): look again. A `Source` refusal (a
   file, `/home` itself, a folder not open to everyone, an unreadable
   pool) comes before the open and keeps the session, for `End`.
9. **The zone of the pool's own `/etc/console.conf`**, else UTC (FAT
   times are local). Rejected: the image's file (the system on this pool
   kept its times in its own zone); always UTC.
10. **`ExportOwner` is the console's identity** (`RESCUE_UID`,
    `RESCUE_GID`; 6K-4b ruling 5), and the job's account too.
11. **`Session::open_kura_at`** rather than a monotonic `now` for both:
    `KuraDestination::open` dates the export pool's changes with its
    `now`, which must be UTC.
12. **The source is the mounted root only.** The rewind preview's export
    offer stays disabled: it is behind `ADMIN_READS`, and an older root
    is that switch's read.
13. **A target of at most 1 KiB** (`TARGET_MAX` = 1024 bytes), where the
    design said 4 KiB: a folder path on an export disk needs no more,
    and the smaller bound keeps the largest request small. Rejected: 4
    KiB (no case needs it).

*What 6K-6a writes.* Nothing reaches the pool: the selection walks the
served read-only pool (K-R2 unchanged). To the export disk, `Admit` opens
it with `WRITE` (6K-1b), and `Plan` opens the destination: FAT32 opens and
`prepare` read only. A **Kura** export disk's `KuraDestination::open` may
settle what its last session left (a pending commit or removal) through
the guarded device, after the consent: that is a write to `/dev/blk1`,
inside the admitted session, which 6K-5's sessions already allowed. A
fresh export pool is opened without a write (checked:
`a_kura_disk_is_planned_too`). It rests on owner ruling Q8 and does not
depend on the rescue write window.

*Tests (6K-6a).* `sumi-proto` `kura::tests::rescue::export` (4: every
request and answer round-trips, a target is a relative folder, malformed
answers are refused); `sumi-kurafs-serve` `export::pool`
(`the_public_selection_takes_only_what_everyone_may_read`, with a folder
others may list but not search, `the_job_id_names_the_export`) and
`export::kura` (`a_kura_open_takes_the_consents_clock_and_the_wall_clock_apart`:
what the export makes is dated on the wall clock); `kurafsd`
`export::tests::wire_steps` (7: the order, no disk (a disk shown earlier
forgotten), a plan that reads only and says what it leaves, a close drops
the plan, a failed open ends the session, a Kura disk planned, a stopped
plan ends the session), `export::wire::tests` (3: the text's bound, one
line, a private folder), `rescue::tests`
(`the_export_is_asked_inspected_admitted_planned_and_ended`,
`the_export_asks_who_and_where`, `a_private_folder_is_not_exported`,
`the_export_zone_is_the_pools`).

*Mutants (6K-6a).* 42 by hand (`select_public`'s three tests and the
folder's own, each field of the job id, `open_kura_at`'s two clocks, the
target and text rules and the flags of the wire, the candidate kept and
spent, the digest check, Cancel only, the order checks, the session ended
on a failure, the job's account, time and collisions, the private folder,
the text's bound and counts, `connection_closed`, the handle, wiring and
folder checks, the source commit): 37 fail a test (5 only after tests were
added: a 0754 folder, names split otherwise, the Kura open's dates, a
candidate forgotten by a failed look, the folder and file refusals'
texts). Four are equivalent: the target's name count in the job id (the
length-prefixed names already delimit it), the session ended after a
failed open or a stopped plan (such a session is no longer live, so
`Sessions::get` no longer gives it and it holds no disk; the end only
clears the slot), `may_plan` taking any live state (the plan's own check
and that end leave no other), and the missing-wiring refusal (the
request then falls to the read-only confinement, which also answers
`ACCESS_DENIED`). One is not seen: the refusal when the mounted pool has
failed since (no host test fails a mounted rescue pool).

*Gaps (6K-6a).* No guest run, and nothing in the guest sends the requests
yet (the menu is 6K-6c, `kura copy-out` 6K-6d): the wire is dead in the
guest but for its decoding. The plan is kept but not run (6K-6b). The
`Watch` does not exist yet, so a closed connection drops a plan, not a
run. `Plan` runs on the rescue loop's one thread: a large folder's
selection and `prepare` stall the loop as admission does (6K-1b's
stall bounds). The refusal once the mounted pool has failed is seen by no
host test. `Plan` on a Kura export disk opens it `ReadWrite`
(`KuraDestination::open`), which may settle the last session's leftovers
on `/dev/blk1` before the plan is shown, so a plan the operator then
declines may already have written there: an open point for 6K-6c's "No:
End, nothing written" screen. No test drives a Kura export disk that has
leftovers through the wire.

## 6L · Trial boot and rewind · R02, R03

- [ ] Separate selected restore, one-shot sealed-system selection and pool
  rewind. Test incompatible system schemas, failed trial, successful trial
  and explicit permanent selection. Preserve current home state on trial.
- [ ] Establish the boundary between rewindable state and consumed trial
  or provisioning authority with M before enabling rewind. Exercise roots
  that predate a trial, consumption, first account or installation change.
- [ ] Preview only eligible roots, offer export, validate confirmation
  against current identity and use the existing slot invalidation order.
  Test stale twins, purge boundaries, lost acknowledgements and second cuts.

**6L-1 (engine, built).** The installation record of rulings Q10–Q13
(format "Installation record (6L-1)", invariant K-L1). Two sealed copies at
blocks 77 and N−78 hold the installation identity, the default system
volume, the trial selector (none, armed, consumed), the provisioning
boundary and a generation. Pool incompatibility bit 1 is required on every
slot; `Pool::format` sets it (so `cargo xtask kura-image` disks carry it, a
fresh `install_uuid` from `random16`). Pools without it are refused in every
mode with `OpenError::PredatesInstallRecord` and left untouched; read-only
diagnosis of them is refused too (a required bit is required to read).
Open takes the newer of two adjacent valid copies or the single valid
one; a writable open repairs the stale copy; contradictions and two bad
copies are `Damaged`. Changes write 77, flush, verify, then N−78, and fail
the pool on any error after the first write. API: `install_record`,
`set_default_system`, `mark_provisioned`, `arm_trial`, `consume_trial`,
`promote_trial`, `rewind_eligible`. A writable `open_at` below the
boundary is `OpenError::Ineligible` before any tree is read or anything
written (the ledger and both record copies are read to find the boundary); read-only `open_at` stays for preview. The purge scratch
region now starts above block 77. Existing development pools must be
recreated by the owner (phase 10 follow-ups). Left for later 6L steps:
xtask does not yet set the boundary (6M owns provisioning; the default
system is set since 6L-2); the boot supervisor, `kura system keep` and
the rescue action do not call the API yet; trial eligibility (schema and
architecture compatibility) is not checked by the engine (since 6L-3b the
architecture, format and feature bits are, below). Since 6L-2
`remove_volume` keeps the default and trial volumes.

**6L-2 (engine and xtask, built).** Retained sealed system volumes (ruling
Q11; recovery spec "Selections across rewind"; format "Retained systems
(6L-2)"; invariant K-L2). *Names.* The first system keeps the name `sys`
(`NAMED_SYSTEM`); a system staged next to it is `system/` and its uuid in
32 lowercase hex (`staged_system_name`, `staged_system_uuid`). Names never
change (the engine has no volume rename, and a rename would live in a
rewindable tree); the record's pointers alone say which system is the
default, so after a promotion `sys` is only a name. *Resolution.*
`Pool::system_to_serve(started_trial)`: the trial this start consumed
(`Some(&StartedTrial)`, the token `consume_trial` returns, neither `Clone`
nor `Copy` and made only in the crate, which must still be the record's
consumed trial, else `NotTheTrial`), else the default pointer. A record
with no default serves nothing, checked before the trial:
`SystemError::NoDefault` (owner ruling 2026-12-19, K-L2 ruling 10; this
replaced the first build's rule 3, which served the volume named `sys`, and
its `NoSystem` and `SystemRole::Named`), whose `Display` says the disk must
be recreated. The rule that applies must name the one live, committed,
attached sealed volume with that uuid, else `SystemError::Missing` or
`Unusable` (two live volumes with one uuid included), and no later rule is
tried; `NoDefault`, `NoRecord` and `Pool(Failed)` complete the set. No disk access. *Protection.*
`remove_volume` answers `Busy`, writing nothing, for the default, an armed
or consumed trial, and (no default set) the sealed `sys`, kept as the disk
was made until it is recreated, although such a pool serves nothing.
*Rewind.* A
writable `open_at` below the newest root is `OpenError::Ineligible`, before
anything is written, when the root lacks the default system as a committed
sealed volume, missing or unusable alike, checked before the stale-copy
repair and the reconciliation (read-only `open_at` of it answers `Missing`
or `Unusable` from `system_to_serve`, for the preview; `rewind_eligible`
checks only the Q13 boundary; `Pool::rewind_refusal` on a read-only
`open_at` of the target previews both reasons, `RewindRefusal {
before_provisioning, default_system }`, while the open answers
`Ineligible` for either; the writable-only `Unsupported` refusal of unknown
`ro_compat` bits is not previewed); on a pool with a default, a root below
the newest can be opened writably only if it is at or above the Q13
boundary and some uuid names a committed sealed system in both it and the
newest root, as `set_default_system` and `promote_trial` accept only a
system of the newest root: necessary, not sufficient, since the uuid must
be the default when the open runs (a root holding the current default is
reachable even with a trial armed, which the open disarms although
`set_default_system` is `Busy`; else `set_default_system` can name it with
no trial armed and other than the consumed trial, and `promote_trial` can
make a consumed trial both roots hold the default), so with fresh uuids a
root is lost to writable opens once the last system it holds, such as a
promoted trial's predecessor, is removed from the newest root; on a pool
with no default only the boundary refuses, and no root is served
(`NoDefault` before the rewind and after it, so the rewind makes nothing
worse); otherwise,
after the stale copies are repaired and before any slot is dropped, an armed trial is disarmed and a
consumed trial whose system the root lacks is cleared, through the 6L-1
write order (guards and both copies checked, 77 then N−78, each read back).
A cut before the slots go leaves the newest root with the trial disarmed;
`sealed_system` (arm, default, promote) now refuses ambiguous and detached
volumes too. *xtask.* `make_image` names `sys` the default after its commit
(generation 2). `kura::stage_system` writes a new sealed system from a
`SysFile` list next to the current one, all or nothing (one commit, no
retries, no clones; every check and write before its one commit, so any
error commits nothing; the old after-commit "record unchanged" check is
gone, as nothing staging calls writes the record), touching neither `sys`,
another volume nor the record; no command calls it yet. `sync_sys` and `refresh_sys` write `sys` in place
only while no trial is armed or consumed and `sys` is the default: else
`refresh_sys` is `Unsafe` before any write and `sync_sys` an error. A
record with no default is refused the same way (ruling 10), and so is
`make_image` without `--fresh` keeping such a disk, each with `NoDefault`'s
text and how to recreate the disk; `run` attaches it as found and prints
that. A cut between `make_image`'s commit and its default leaves such a
disk. Tests: engine `pool::system::tests` (18, now 19:
names, the resolution order on writable and read-only pools, every
fail-closed case, no-default resolution, remove protection, rewind disarm
for a trial armed at and after the target, consumed trial kept or cleared,
refused target and its preview, a refused target with an armed trial to
disarm and one holding an unusable volume with the default's uuid, both
writing nothing, the rewind's write order, every cut through
a rewind, refused record writes, a default sharing its uuid wherever the
twin is listed (first a no-default `sys` sharing its uuid, until ruling 10
removed the named rule),
a trial served only for its own start's token (stale, replaced and
foreign tokens refused), the rewind preview agreeing with the writable
open on every root, the newest root's default unchecked, the preview
agreeing root by root with the writable open (`Ineligible` exactly when it
names a refusal, success otherwise) on five more histories (no default, a
root with no system, an unusable default, an armed trial whose default the
target lacks, provisioned at the newest root), and a token kept in one
process serving its trial across a reopen while the record says
`Consumed`, the documented gap below; ruling 10 added
`without_a_default_nothing_is_served_not_even_sys` and
`the_no_default_refusal_says_to_recreate_the_disk`), the four
`compile_fail` `StartedTrial` doctests and one that reads a token; xtask `kura::system_tests` (3: staging
leaves the record, the served system and every other volume's bytes and
metadata unchanged; a failed staging commits nothing; the host never
rewrites `sys` while a trial is armed or consumed or another system is the
default) and `make_image_writes_a_clean_pool_with_the_system_volumes` (a
default); three older xtask tests now make their no-`sys` and file-`sys`
pools directly (`stage3_image_with`) instead of removing the protected
`sys`. 31 mutants (an unchecked given trial, a record-only trial rule, a
trial or default falling back, kind, commitment, detachment and uniqueness
dropped from the volume check, the named rule unchecked, a failed pool
answered, the trial, consumed trial, default or no-default `sys`
unprotected, the check skipped, an armed trial kept or every or no consumed
trial cleared on rewind, the record written after the slots, a missing
default allowed or no default refused, the default check moved after the
repair and reconciliation, only a missing (not an unusable) default refused, every writable open reconciling, the
reconcile error ignored, the host guard blind to an armed trial, a
consumed trial or another default, no default from `make_image`, a staging with retries, a staging
into `sys`), and 11 more after the spec and quality reviews (the token check
dropped, the token ignored for a record-only trial, `StartedTrial` made
`Clone + Copy`, its constructor public, the named rule without the uuid
uniqueness check, the preview checking the newest root, ignoring the
boundary or ignoring the default, a staging that commits before its files,
commits what it wrote on an error, or checks its list after making the
volume), 42 in all, fail them. For ruling 10, xtask's
`a_disk_without_a_default_is_kept_and_the_reason_says_how_to_recreate_it`
and `sync_refuses_a_pool_without_sys_or_a_default` (which replaced
`sync_makes_a_missing_sys`; `stage3_image` now names a default, and
`no_default_image` makes the refused shape); its mutants (`sys` served by
name again, a trial served with no default, the host's no-default case
allowed, `make_image` keeping a no-default disk) fail them. Owner rulings 2026-12-19 (rulings section, 17): the ten
in K-L2's "Owner rulings 2026-12-19 (6L-2)", 1–9 accepted and 10 made
stricter (a pool with no default is not served), which settles the
conflict the first ruling 10 had with "a name in a rewindable tree never
chooses the system"; the format spec's "Retained systems (6L-2)" marks
rulings 1–7, 9 and 10 "owner ruling 2026-12-19", and ruling 8 (the host
refresh refusal), which concerns only xtask, lives in K-L2's Host bullet
and its rulings list. Not built in 6L-2, built since:
`kurafsd` serving the resolved system, refusing a no-default pool with
`NoDefault` and its recreate text, and the per-boot answer surviving a
`kurafsd` restart (6L-2b, below: `init`'s boot latch; the `StartedTrial`
token still lives only in the process that consumed the trial, as
`a_token_kept_in_one_process_serves_its_trial_across_a_reopen` pins);
`kura system keep` and a disarm/discard operation for an armed or consumed
trial, which closed the "operator stuck" gap (6L-3, below); the trial boot
(6L-2b). Still not built: the rescue action (6J-7 stopped short of it,
its unseen ruling 1); a command that stages
(`stage_system` has no caller). Run disks made before 6L-2 keep no default,
are not served (6L-2b) and must be recreated.

**6L-3 (engine, serve, proto and `kura`, built; host only).** Owner ruling
Q12 (a default of the 6J–6M question list, which the owner answered on
2026-12-19 with "Use the defaults for anything not answered"; recorded
above under "Owner rulings 2026-12-19 (6J–6M questions)", item 12:
"Promotion: online `kura system keep` under `kura.maintenance` approval
plus a rescue action; "startup succeeded" is not detected: default.")
covers `keep` and the rescue interface only. The online `list`, `try` and
`discard` are 6L-3's own choices, not the owner's: unseen ruling 13 under
"Rulings the owner has not yet seen (6L-3)" says why.
*Engine* (crates/sumi-kurafs/src/pool/trial.rs). `Pool::discard_trial`
clears an armed or a consumed trial (the selector becomes none, the default
stays) and answers its uuid; with no trial it is `NotFound` and writes
nothing; the trial's volume need not be usable, so a broken trial can
always be dropped. `Pool::systems` lists one `SystemEntry` per uuid for
every live sealed volume and every system the record names (the default
first, then the trial, then by volume name; a pointer naming no live
volume is listed with no volume; `usable` is 6L-2's `system_volume`).
`Pool::trial_refusal(TrialChoice)` previews, with no disk access and
whatever the mode, what refuses `Try(uuid)`, `Keep` or `Discard`
(`TrialRefusal`: `NoRecord`, `NoDefault`, `Uncommitted`, `NoSuchSystem`,
`Unusable`, `IsDefault`, `AlreadyArmed`, `NoTrial`, `NotStarted`,
`Stale`, each with a `Display` that says what to do), and
`Pool::choose_trial(choice, &seen)` makes the choice only if the record
is still `seen` (the whole `InstallRecord`, generation included, else
`Stale`) and the preview allows it, through `arm_trial`, `promote_trial`
or `discard_trial`: one record change in K-L1's write order (77, flush,
read back, N−78, flush, read back, 77 again); a refusal writes nothing,
`TrialError::Pool` carries `ReadOnly`, `Failed` or a failed write (which
fails the pool). This closes 6L-2's "operator stuck" gap: with a trial
armed and a rewind target without the default, the operator discards the
trial, names a default the target holds (`set_default_system`, while it is
in the newest root), and the rewind is eligible. Trial compatibility
(boot module, architecture, storage format, account and service schemas)
is **not** checked: a sealed volume carries no such information, so any
committed, attached sealed volume other than the default can be tried
(gap below; since 6L-3b the architecture, storage format and feature bits
are checked, 6L-3b below). *Serve and wire* (crates/sumi-kurafs-serve/src/management/maintenance/system.rs,
crates/sumi-proto/src/kura/system.rs). Four operations appended to `Op`,
all `kura.maintenance`, versioned and strict: `Systems` (tag 21, verb
`system-list`, a read), `SystemTry` (22, `system-try`, the volume `sys` or
`system/` and 32 lowercase hex, nothing else), `SystemKeep` (23,
`system-keep`) and `SystemDiscard` (24, `system-discard`), the last three
changes (revision and nonce required, every other field zero). Each is one
privd approval for the exact request; a personal connection is refused
for all four, whatever the uid (uid 0 included). Prepare refuses before any
box with a typed status (`NoRecord`/`NoDefault` `UNSUPPORTED`,
`Uncommitted`/`Stale` `BUSY`, `NoSuchSystem`/`NoTrial`/`NotStarted`
`NOT_FOUND`, `Unusable` `DAMAGED`, `IsDefault` `EXISTS`, `AlreadyArmed`
`NOT_EMPTY`; a read-only mount `ACCESS_DENIED`; changes on an unsaved pool
`BUSY`, the list taking it as it is). The approval also binds the record it
was prepared on: a record that moved before the answer refuses the change
(`BUSY`, nothing written). Every answer is the new row `Row::Systems` (tag
7, versioned, never paginated, management only): at most `SYSTEMS_MAX` (8)
`SystemRow`s (name, uuid, default, trial none/armed/consumed, usable;
flag bits 1, 2, 4, 8, others malformed), the default and the trial first,
and the count of the rest only when full; at most one default and one
trial, never the same row, distinct nonzero uuids, and a name only of
request components (`row_carries`) or empty: empty for a pointer naming no
live volume, and for a volume whose name the row cannot carry (the pool
allows `.` and `..` components, a request does not), so a list never fails
on a name the pool allows. A change writes only the record, which is no
commit, so its page carries the revision it was approved at; a change
approved on a clean pool that took unsaved changes since waits for the
commit (`BUSY` at consume, nothing written), as every maintenance change
does. The trusted prompt names the subject and the default: `boot S once;
default stays D`, `make trial S the default; D is kept`, `discard the
armed|started trial S; default stays D`. privd shows `<program> wants to
<prompt>` only if `sumi_style::admin_box::fits` it (three rows of 56
characters, broken only at spaces and commas; else `NO_SPACE` before any
box), so the wording is short enough for the worst case: both names staged
(`system/` and 32 hex, an unbreakable 39-character word each) and the
program `session 4294967295`. A name longer than 39 characters is shown as
the system's uuid (32 hex digits). *`kura`*
(user-std/tools/src/bin/kura/system.rs): `kura system list`, `try SYSTEM`
(`sys`, `system/HEX`, or a staged system's bare 32-hex uuid, either case, read as `system/HEX`), `keep`,
`discard`; `maintenance::run` accepts only `Row::Systems` for them, and a
change's answer only at exactly the revision it bound; each refusal has its
own plain line (`system::explain`), then the systems are printed. *Rescue
interface.* The rescue menu was to call the same three engine functions:
`systems` for the list, `trial_refusal` for each choice it shows (a refused
choice to stay visible with its reason: an extension of owner ruling 3 of
2026-12-19, which names later actions, not refused choices: "Later actions
(export, rewind, reinstall) shown disabled with a reason: yes (default)",
item 3 of "Owner rulings 2026-12-19 (6J–6M questions)" above; the
extension is a choice the owner has not yet seen, 6L-3 unseen ruling 14),
and `choose_trial` with the record it showed, so that a stale confirmation
is refused. Not built: `kurafsd rescue` mounts read-only (6J-4b), where
`choose_trial` answers `ReadOnly`, so the action needs a writable open,
which 6J-7 found to be more than a narrow amendment of K-R2 and did not
build (its unseen ruling 1 gives the owner's choices).
*The trial boot hook* was specified here and is built by 6L-2b (below):
after the pool opens writably and before any tree node is served, the
boot's first `kurafsd` start consumes an armed trial once, serves it, and
falls back to the default when it is `Missing` or `Unusable`; a read-only
start consumes nothing and serves the default; `NoDefault` serves nothing;
a restart within the boot serves the system the boot started with through
`init`'s boot latch. Tests: engine
`pool::trial::tests` (10: discard in each state with the default kept, the
record on disk and a reopen; a broken trial discarded but not kept; keep
only of a consumed trial; try and every refusal previewed exactly as the
choice refuses it, writing nothing; a stale or read-only choice changing
nothing; the 6L-2 stuck scenario resolved by discard then
`set_default_system`; the write order of try, keep, discard armed and
discard consumed; every cut (each write, a failed flush, eight power-cut
seeds) leaving the old or the new record and the choice made at most once;
a rewind meeting each new state: discarded, armed by a try, consumed held
and lost, kept (the old root refused untouched); the list's order, flags,
missing and foreign pointers and a failed pool); serve
`management::maintenance::tests::system` (8: every request refused on a
personal connection for uids 0, 1, 55, 1000 and `u32::MAX` with no I/O,
and an approval refused to another stamp; try, keep and discard through
approvals, each answered at its own revision; every typed refusal before a
box, unsaved changes, no default, a read-only mount, and the status of
every engine refusal; a record moved after the box refusing the change;
every prompt's exact text, checked with `sumi_style::admin_box::fits` for
`kura`, `session 2` and `session 4294967295` with a staged default and a
staged subject (the list at the widest revision, try, discard armed and
started, keep, and again with the names swapped after a keep); a 64-byte
name shown as the uuid and a `system/..` volume listed empty, the list and
a change after it answering; twelve systems listing eight and counting
four; keep and discard approved on a clean pool refused `BUSY` with
nothing written once it took unsaved changes); proto
`kura::tests::system` (4: tags, verbs, action, strict fields and the
`try` name rule; the row's pinned bytes, every flag byte, truncation and
version; every contradiction, an empty name on any row, `row_carries`,
`SYSTEMS_MAX` = 8); `kura` `system::tests` (4: exact command scope and
help; a change ending only on the systems row at its own revision; each
refusal's line; the list and done lines); engine
`a_record_that_moved_only_in_generation_is_stale` (the 11th: try then
discard leaves a record equal to the one shown but for its generation,
and every choice bound to the old one is `Stale`, writing nothing); privd
`kura_maintenance_requests` (the four as `kura.maintenance` targets asked
of `admin` with a password, and a `system-try` naming anything but `sys`
or a staged system refused). 34 mutants of the engine (16), serve (7),
wire (6) and `kura` (5) fail these tests, and 14 more of the fix
round (listed under "Rulings the owner has not yet seen (6L-3)"). No on-disk change: the
record gains no state, so no feature bit (Q10). Not built: the rescue
menu's trial action and its writable open (6J-7 stopped short of it, its
unseen ruling 1); an online
`set_default_system` (the stuck operator's second step has no command:
from `kura` alone the way out is `discard`, then `try` the old system,
boot it (6L-2b's trial boot) and `keep` it; the host refresh
of `sys` is freed by the `discard` alone); removal of a retained system (a discarded trial or
an old default after a keep is no longer protected, but no command removes
it); trial compatibility checks (needs a system manifest, e.g. with
staging in 6M; built in 6L-3b for the architecture, format and feature
bits); a command that stages (`stage_system` still has no
caller); no guest run.

### Rulings the owner has not yet seen (6L-3)

Made while building 6L-3; each is in the code and the tests, and each can
change:

1. **One discard for both states.** `kura system discard` clears an armed
   or a consumed trial alike; the default stays. A trial whose volume is
   unusable can still be discarded (never kept).
2. **A second try while one is armed is refused** (`NOT_EMPTY`, "discard it
   first"), as 6L-1's `arm_trial` already was (`Busy`); a consumed trial is
   replaced by a new try, as in 6L-1.
3. **Keep needs a started trial.** Keeping an armed trial that no start has
   tried is refused (`NOT_FOUND`, "no started trial to keep"), since the
   proposal of the recovery spec's "Trial system" item retains the prior
   default "until startup succeeds and the operator explicitly promotes
   the trial": a
   keep follows a start of the trial. (Q12 names the keep, not when it is
   allowed.)
4. **A choice binds the whole record it was shown.** The approval (and the
   rescue interface's `choose_trial`) is refused if the installation record
   changed at all since the preview, generation included, even when the
   change was to the same effect.
5. **The list needs approval too.** `kura system list` is a
   `kura.maintenance` read like `status --details`; no personal connection
   gets any `kura system` answer, and the list is not public. It takes an
   unsaved pool as it is; the three changes wait for the commit (`BUSY`,
   which `kura` asks again before any box).
6. **A system is a sealed volume.** The list shows every live sealed volume
   and every system the record names; `try` names one only as `sys` or
   `system/` and 32 lowercase hex on the wire (the CLI also takes a staged
   system's bare 32-hex uuid, either case, as `system/HEX`). A sealed volume with any other name is listed but
   cannot be tried.
7. **No compatibility check.** Superseded by the owner ruling of
   2026-12-19; built in 6L-3b. (It had armed and booted any usable sealed
   volume other than the default, compatible or not, departing from the
   recovery spec's "Trial system" item.)
8. **No online set-default or system removal.** No online `set-default`
   and no system removal; the stuck operator is freed in the engine
   (discard, then `set_default_system`), and from `kura` alone through
   discard, then try, boot (6L-2b's trial boot) and keep (the
   host refresh of `sys` is freed by the discard alone). Since 6L-3b the
   try needs the old system to carry a compatible manifest: one sealed
   before 6L-3b, or built for an earlier pool format, cannot be tried
   back, and then only the engine's `set_default_system` frees the
   operator.
9. **Statuses.** `UNSUPPORTED` for no record or no default (one status;
   `kura` says one line true for both: the pool keeps no installation
   record or names no default system, so no trial can be chosen, and only
   a recreated pool has both), `BUSY` for unsaved changes or a moved
   record, `NOT_FOUND` for no such system, no trial or no started trial,
   `DAMAGED` for an unusable system, `EXISTS` for trying the default,
   `NOT_EMPTY` for an armed trial, `ACCESS_DENIED` for a read-only mount
   or a missing grant. Why: these are statuses the wire already has, so no
   new status is added, and each is the one other maintenance operations
   already use for the same kind of refusal (`BUSY` is what `kura` already
   asks again on before any box; `ACCESS_DENIED` is a missing grant or a
   read-only mount everywhere). A status need not carry the whole reason:
   `kura` prints a plain line for each refusal (`system::explain`).
   Partly superseded by 6L-3b's unseen ruling 9, which adds one new
   status, `INCOMPATIBLE`, for a system not made for this one; the rest
   stands.
10. **One answer, at most eight systems.** Every `kura system` request
    answers one `Row::Systems` of at most eight, the default and the trial
    first, with the count of the rest; a change answers at the revision it
    was approved at, since the record is no commit.
11. **Prompt wording** (fix round). `boot S once; default stays D`, `make
    trial S the default; D is kept`, `discard the armed|started trial S;
    default stays D`: short enough that privd's box shows it for any
    `session N` with both names staged. A system name longer than a staged
    one (39 characters) is shown in the prompt as its uuid.
12. **Names the row cannot carry** (fix round). A sealed volume whose name
    is not request components (the pool allows `.` and `..`) is listed
    with an empty name (`kura` prints `(name not shown)`; `(no volume)`
    stays for a pointer to no live volume), so a list never fails. Such a
    system cannot be tried by name anyway (rule 6). *Amended in clean-up
    wave A:* a row cannot tell those two apart when it is an unusable
    default or trial (no volume, or a volume whose name is not carried),
    so `kura` prints `(no volume, or name not shown)` there; any other
    empty name is `(name not shown)`, since only the default and the trial
    are pointers and a usable row has a volume.
13. **Online `list`, `try` and `discard` exist** (beyond Q12, which named
    only `keep` and a rescue action). `try`: something must arm a trial
    before the rescue menu (6J-7) exists, or `keep` would have nothing to
    keep. `discard`: 6L-2's accepted "operator stuck" gap needed a way to
    clear an armed or consumed trial (the host refresh of `sys` and some
    rewinds wait on it). `list`: a choice needs a list to choose from and
    to show what is armed or started. All three are under
    `kura.maintenance`, as `keep` is.
14. **Refused trial choices stay visible in the rescue menu** (clean-up
    wave A, recorded as a ruling): the menu (6J-7) is to show each trial
    choice `trial_refusal` refuses, with its reason, rather than hide it.
    Owner ruling 3 of 2026-12-19 names later actions shown disabled with a
    reason, not refused choices; this extends it.

Mutants (34, each failing at least one of the tests above): engine E1
discard clears only an armed trial, E2 discard writes the trial back, E3
no stale-record check, E4 choose skips the preview, E5 keep of an armed
trial allowed, E6 try ignores an armed trial, E7 try of the default
allowed, E8 try ignores unsaved changes, E9 try with no default allowed,
E10 keep skips the volume check, E11 discard with no trial previewed as
allowed, E12 the trial not listed, E13 every system usable, E14 every
live volume listed, E15 discard in memory only, E16 discard refusing an
unusable consumed trial; serve S1 an armed trial answering `EXISTS`, S2 the
change ignoring its approved record, S3 prepare skipping the preview, S4 a
personal connection listing, S5 a read-only mount preparing a change, S6
changes prepared on an unsaved pool, S7 the list refused on an unsaved
pool; wire P1 `try` not maintenance, P2 `try` taking any volume, P3 two
defaults accepted, P4 undefined flag bits accepted, P5 a paginated row
decoded, P6 the list counted as a change; `kura` C1 a change accepted at a
later revision, C2 a system request ending on another row, C3 `keep`
parsed as `discard`, C4 a bare uuid not lowercased, C5 a busy before the
box reported as after it.

Fix-round mutants (14, each failing at least one test): F1 the old try
wording (does not fit the box), F2 an armed trial called started, F3 keep
and discard naming the default as their subject, F4 a 64-byte name shown
whole, F5 a name the row cannot carry sent as it is, F6 `SYSTEMS_MAX` 9,
F7 the list not cut at `SYSTEMS_MAX`, F8 the rest not counted, F9 consume
skipping the unsaved-changes check, F10 staleness ignoring the generation,
F11 an empty name refused on a usable row again, F12 `row_carries` without
its 64-byte bound, F13 an uncarried name printed as `(no volume)`, F14 the
old no-default-only `UNSUPPORTED` line.

**6L-3b (engine, serve, proto, `kurafsd`, `kura` and xtask, built; host only).**
Owner ruling 2026-12-19, word for word: "Compatibility check: add one to
`kura system try`, and to any trial choice, before the Stage 6 merge."
Its scope is the coordinator's recommendation, to which the owner answered
"Agree with your recommendations": "Offer or boot only sealed systems for
this architecture whose pool format and feature bits this system can
read, as the recovery spec requires. Refuse others with a clear message."
(the recovery spec's "Trial system" item: "Offer only retained, sealed
systems compatible with this boot module, architecture, storage format,
account and service schemas"). An earlier text of this plan quoted that
recommendation as the owner's own words. It supersedes 6L-3's unseen
ruling 7 (invariant K-L2,
"Compatibility"; format spec "System manifest (6L-3b)"). *Metadata.* A
sealed volume recorded nothing of what it was built for (`etc/image` is
one fixed line that `stdfs` checks), so a system now carries a manifest in
its own tree, `etc/system` (crates/sumi-kurafs/src/format/system.rs,
`SystemManifest`, `SystemArch`): five strict text lines, at most 128
bytes, decoded only in their one canonical form. It is a file, not a pool
structure, so the pool format and feature bits do not change. *The
predicate* (crates/sumi-kurafs/src/pool/compat.rs, `Pool::compatibility`,
`judge`): the manifest reads and decodes; its architecture is the one the
engine was compiled for; its format is the engine's `FORMAT_VERSION` and
the pool's; it declares no bit the engine does not know; it reads every
incompat and current ro_compat bit of the pool. Otherwise an
`Incompatibility` (`NoManifest`, `Unreadable`, `Malformed`, `Arch`,
`Format`, `UnknownFeatures`, `MissingFeatures`), each with a plain message.
*Every path uses it:* `Pool::systems` marks each usable system other than
the default (`SystemEntry::compatibility`); `trial_refusal` (so
`choose_trial`) refuses a try or keep with `TrialRefusal::Incompatible`
after its other rules; `arm_trial` and `promote_trial` answer `Invalid`
(after the record's own rules, so their earlier answers stand);
`system_to_serve` answers `SystemError::Incompatible` for the start's
trial (`system_to_serve_again`, a restart, checked a latched trial too
until clean-up wave A; ruling 5 below says why it no longer does). These
now take `&mut self` (the check reads the tree). *At boot*
(user-std/kurafsd/src/system.rs) an incompatible consumed trial is treated
like a missing or unusable one, 6L-2b's unseen ruling 6: the same start
serves and latches the default, logs `trial not served: the trial system
was not made for this system: <why>; serving the default system`, and the
trial stays consumed (not booted again; `keep` refuses it, `discard`
drops it). *Wire* (changes, stage 6 unmerged, so `MAINTENANCE_VERSION`
stays): each `Row::Systems` row gains one byte after its flags,
`SystemCheck` (0 not checked, 1 compatible, 2–8 the seven reasons), strict:
any other byte, or a check that disagrees with the row (not checked
exactly when the row is the default or unusable), is `BAD_MESSAGE`; and a
new status `INCOMPATIBLE` (−115) answers a refused `system-try` or
`system-keep` before any box. *Serve*
(crates/sumi-kurafs-serve/src/management/maintenance/system.rs)
`refusal_status` and `system_check`; *`kura`*
(user-std/tools/src/bin/kura/system.rs) prints each refused system's
reason in the list (`not made for this system, cannot be tried: it was
built for another architecture`, and a started incompatible trial as
`trial, started: discard it`) and one line for each `INCOMPATIBLE`. The
6L-2, 6L-2b, 6L-3 and 6L-4 fixtures now give their staged systems a
manifest (engine, the 6L-4 rewind tests' TRY and NEXT, serve, `kurafsd`
system and rescue tests, xtask `kura::system_tests::next_list`); 6L-4's
expectations are unchanged. *xtask* (xtask/src/image.rs,
`system_manifest`) adds `etc/system` = `SystemManifest::for_arch(guest
arch).encode()`, mode 0644, right after `etc/image` in `sys_files_for`,
which builds every `sys` list, x86 and ARM (the pressure image appends
to one), so `make_image`, `refresh_sys`, `sync_sys` and `stage_system`
write it; a run disk made before gets it in `sys` at its next refresh.
`Pool::compatibility` was public so the host could ask it; since clean-up
wave A it is crate-internal (ruling 11) and the host asks `Pool::systems`. The guest's
`stdfs` check of `/sys/etc` now expects `system` and its header and arch
line. Tests: `sumi-kurafs` `pool::compat::tests` (8: the
manifest's one form; the judgement on every rule; a compatible system
listed, tried, armed, started and kept; a wrong architecture refused in
the list, the try, the arming and a read-only open; a wrong architecture
never served at a start or a restart nor kept, discard allowed; unknown
and missing feature bits and another format refused; seven kinds of
missing or malformed manifest refused; a manifest under a damaged node
`Unreadable`); `sumi-kurafs-serve`
`an_incompatible_system_is_listed_with_why_and_refused_before_any_box`;
`sumi-proto` `kura::tests::system` (the byte pinned, every byte value,
every contradiction) and `INCOMPATIBLE` distinct; `kurafsd`
`an_incompatible_trial_falls_back_to_the_default_and_records_it` (a wrong
architecture and no manifest: the default served and latched, the trial
consumed, a restart and the next boot serving the default); `kura` list
reasons and refusal lines; xtask
`image::tests::each_architecture_s_sys_holds_its_exact_system_manifest`
(each guest's list holds `etc/system` once, mode 0644, with the exact
bytes) and `every_build_with_sys_has_one`, and
`kura::system_tests::a_staged_build_carries_its_manifest_and_passes_the_engine_s_check`
(a system staged from the host architecture's build list passes
`Pool::compatibility`, is listed compatible, armed, consumed and served;
the other architecture's is refused as `Arch`; the made `sys` of the test
list, with no manifest, as `NoManifest`). Mutants: below. Not built: account and service
schema checks and irreversible-migration refusal (no versions exist);
a check of the default (never checked); no guest run (the
`stdfs` change included).

### Rulings the owner has not yet seen (6L-3b)

Made while building 6L-3b; each is in the code and the tests, and each can
change:

1. **The manifest is a file in the sealed tree**, `etc/system`, not a pool
   or volume record, so no feature bit and no format change (Q10 not
   touched), and it is sealed with the system it describes. `etc/image`
   is left as it is (`stdfs` checks its exact line).
2. **Exact match, both ways.** The candidate's format must equal this
   engine's and the pool's; its declared bits must all be known to this
   engine; and it must read every bit the pool requires or carries now.
   So a system built by a newer engine (a later format or a new bit) is
   refused as well as an older one: "can read" is read as "the running
   engine reads everything the system will use, and the system reads
   everything the pool holds". A newer format will need a migration rule
   of its own.
3. **Unknown means refused.** No manifest, an unreadable one and a
   malformed one (a later manifest version included) are three refusals,
   never compatible. **Systems sealed before 6L-3b** have no manifest and
   cannot be tried or kept; as default they still boot. xtask writes a
   manifest into every build since 6L-3b, so this is every system staged
   before it.
4. **The default is never checked**, nor `set_default_system`: the default
   is the system that was made or kept, and refusing it would stop a boot
   the owner's ruling does not address. A keep is checked, so an
   incompatible trial cannot become an unchecked default.
5. **An incompatible trial at boot is a failed trial** (6L-2b unseen
   ruling 6): the default is served in the same start and latched, and the
   trial stays consumed, so it is not booted again and keep refuses it.
   *Revised 2026-12-20 to follow the owner-accepted 6L-2b ruling 10, on
   the coordinator's direction (not an owner ruling):* a restart checks no
   role. The latch keeps the boot's trial for the boot, and the first
   start already checked it; a re-check could only turn a trial the boot
   runs into no `/sys`, since the running engine may set a ro_compat bit
   during the boot (snapshots, scrub, timing) that the trial's manifest
   lacks, and sealed manifests are not written in a boot. A restart still
   serves nothing when the latched volume is no longer one live,
   committed, attached sealed volume (6L-2b ruling 3), since then there is
   nothing to serve. Before the revision a restart re-checked a latched
   trial and served nothing when it failed.
6. **"This system" is the running storage engine**, which on Sumi is the
   boot module's `kurafsd` (it serves `kura system` and makes the start's
   choice); the rest of the boot module is not checked. Checking it
   would mean the kernel and its system call ABI, the supervisor and the
   other boot-module programs against the trial's userland (its `std`, C
   library and services), which needs an ABI version the kernel and every
   build declare and a rule for what each side may require of the other;
   none exists yet. Every system today is built from one tree with the
   boot module it runs under, and a failed trial returns to the default
   at the next boot, so this step leaves it out; the K-L1 and K-L2 gaps
   and the format spec's "Not covered" say so.
7. **Refusal order.** The compatibility refusal comes after every earlier
   rule (no record, no default, unsaved changes, the default, an armed
   trial, no such or an unusable system), so answers that existed before
   are unchanged; `arm_trial` and `promote_trial` answer `Invalid`.
8. **The list marks why**: one byte per row, not checked exactly for the
   default and for unusable systems; `kura` prints the reason and does not
   offer `keep` for an incompatible started trial.
9. **A new status**, `INCOMPATIBLE` (−115), not `DAMAGED` or `UNSUPPORTED`:
   the system is sound and the pool supported, and the CLI needs to say
   "kura system list says why". *Amended in clean-up wave A:* a manifest
   that cannot be read (`Unreadable`) is damage a scrub may find, not a
   system made for another, so a try or keep refused for it is `DAMAGED`,
   worded as damage (`TrialRefusal`, `SystemError`, `kura`); the list keeps
   its `SystemCheck::Unreadable` byte and `kura` prints it as damaged.
10. **Account and service schemas and irreversible migrations are not
    checked** (nothing records their versions, and no migration says
    whether it can be undone); the K-L1 and K-L2 gaps say so.
11. **Every build carries the manifest**, the default `sys` included
    (harmless: the default is never checked, and a `sys` that is later a
    retained system can then be tried again); a run disk made before
    6L-3b gets it in `sys` at its next host refresh, while a system
    already staged keeps none. The engine's `Pool::compatibility` was
    public, a read-only check the host tests asked; *amended in clean-up
    wave A:* it is `pub(crate)`, since it trusts its caller to pass one
    usable sealed volume, and the host reads the check from
    `Pool::systems`.
12. **The guest's `stdfs` check expects `/sys/etc/system`** and checks
    only its header and arch line (the engine checks the rest).

Mutants (34 written, 33 fail at least one of the tests above): engine
E1 the architecture not judged, E2 the format not judged, E3 the pool's
format ignored, E4 the engine's format ignored, E5 unknown incompat bits
accepted, E6 unknown ro_compat bits accepted, E7 the pool's incompat bits
not required, E8 its ro_compat bits not required, E9 a manifest decoded
without the canonical round trip, E10 an `etc` that is no directory
called unreadable, E11 a read error called no manifest, E13
`system_to_serve` serving an incompatible trial, E14 a restart checking no
role, E15 a restart checking every role, E16 `trial_refusal` without the
check, E17 a keep previewed without it, E18 a try previewed without it,
E19 the list marking every system compatible, E20 the list checking the
default, E21 `arm_trial` without the check, E22 `promote_trial` without
it; `kurafsd` K1 no fallback for an incompatible trial; serve S1
`DAMAGED` for an incompatible system, S2 a wrong architecture's row byte
`Compatible`; wire P1 the check-versus-row rule dropped, P2 an unknown
check byte read as not checked; `kura` C1 no line for a refused try, C2
the list not saying why, C3 `keep` still offered for an incompatible
started trial; xtask X1 the staged fixture without a manifest, X2 the
build list without it, X3 the ARM manifest written as x86, X4 its mode
0o755. (Clean-up wave A removed the restart check, so E14, a restart
checking no role, is now the code itself; E15, a restart checking every
role, is killed by
`a_restart_serves_its_latched_trial_without_a_second_check`.) E4, E15 and
a first E10 (a missing manifest called unreadable, which showed the
`NotFound` arm unreachable, so it was removed) survived the first run and
are killed by tests added after it. Equivalent: E12, the kind check
dropped, since a directory's size is 0 and so reads as an empty, malformed
manifest anyway.

**6L-2b (kurafsd, init, built).** `kurafsd` serves the system the
installation record selects instead of the volume named `sys` (K-L2,
"Serving"). *The choice* (`user-std/kurafsd/src/system.rs`, `choose` and
`start_system`), made once per process right after the pool's open and
before the early window hands the held publish opens over: with an empty
boot latch (this boot's first choice) a writable pool calls
`consume_trial()` once and `system_to_serve(started.as_ref())`, falling
back to `system_to_serve(None)` when the trial is `Missing` or `Unusable`;
a read-only pool (the `mount_read_only` test argument) cannot consume and
asks `system_to_serve(None)`. A consume that fails starts no trial (the
recovery spec's "a failed or uncertain consume prevents handoff"): one
refused before its first write leaves the trial armed for the next boot,
and the default is served and recorded (`the trial selector could not be
consumed: …`); a failed write fails the pool, and nothing is served. A
selected system that is missing or unusable serves nothing as `/sys`: the
line `no system served as /sys: <why>` is logged once, the `sys` and `bin`
publish opens are refused (`NOT_FOUND`), the rest of the tree is served and
the storage report stays `Mounted`; `init`'s second-stage read then answers
`UNAVAILABLE` while `kurafsd` runs, NoSystem (6J-5b's mapping, unchanged,
`a_dead_sys_mount_is_no_system_while_kurafsd_runs`). *A record with no
default* (or none) is not served at all (owner ruling 2026-12-19, ruling 7
below): the normal start reads the record right after it finds the Kura
partition (`sumi_kurafs::read_install_record`: the labels and both
copies, chosen as the open chooses, nothing written), before the purge
guard replay, the record repair and the open (`decide::before_open`,
`NoPool::NoSystem`), and stops with the new storage report
`Stopped(NoDefaultSystem)` (detail byte 8), logging `blk0: pool:
<NoDefault's text>; storage stopped (no default system, 1 of 5 tries)` once.
It serves nothing (no homes, no tree, every request `IO` but the report),
and the pool is never written. `init` maps the report to the rescue
model's new `Storage::NoDefaultSystem` and `Cause::NoDefaultSystem` ("The
disk names no default Sumi system, so Sumi cannot start from it. It must be
recreated."), with `Access::ReadOnly` (the pool is intact: rescue may read
it and copy files out), and goes to rescue at the report, with no
second-stage wait. A pool that reaches the open anyway (a record changed
between the two reads, which nothing does) is stopped after the open and
before the choice (`system::unservable`), though its open may then have
written (a stale copy repaired, a guard replayed). `NoDefault`'s text no
longer says "left untouched"; it says the storage service reads the record
before it writes anything and stops there. *The tree*
(`Fs::serve_system`, `Fs::served_system`, `Fs::system_root`): the served
volume is part of `Fs`'s state, set once per process (a second call is
`EXISTS`), inherited by `recovery_read_view`; slices and the `sys` budget
follow it (`volume_kind`), and `open.rs`'s `sys` and `bin` nodes use
`system_root` instead of `volume_root("sys")`. `SYS_VOLUME` is kept for
`make_image`, tests and rescue (below). *Restarts*: the boot latch
(`sumi_proto::storage::latch`), a one-page memory object `init` makes at
boot and keeps (never closed), lent to each normal start of
`sumi_config::DISK_HOLDER` (not `args = rescue`) as `boot_latch`
(`sumi_supervise::latch::gets_latch`), writable for the boot's first start
that gets it and only while all zero, read-only for every later start and
once anything is in it (`latch_rights` with `init`'s lent-once flag;
`init` reads it before each start, `graphical::Startup::latch_for`). The first start writes
`[1, 0 × 15, uuid]`; a restart reads it, consumes nothing and serves that
system again through the new `Pool::system_to_serve_again(uuid)`
(`NoDefault` first; the one usable sealed volume with the uuid, else
`Missing` or `Unusable`; role `Default`, `Trial`, or the new
`SystemRole::Retained` when the record selects another since). No latch
(none lent, unreadable, or empty and not writable) serves the default and
consumes no trial; a damaged latch serves nothing. Before anything is
consumed the start writes zeros over an empty latch (`latch_to_use`), so
a start that could not record its choice never consumes: otherwise its
restart, lent the still-empty latch writable, would choose again as a
first start and serve the default (or a trial armed since) under the
boot's running trial. A latch write that still fails after the probe is
logged (`unrecorded_line`); then, as after a first start that served
nothing or never got that far, a restart finds the latch empty and
read-only, so it starts no trial and serves the default. Each case without
a latch is one line, `no boot latch (<why>): no trial is started this
boot` (`latch_to_use`).
`kurafsd` logs `serving /sys /bin /usr /applications`, the line the boot
scripts wait for, only when a system is served, else `serving /usr
/applications; no system is served as /sys and /bin` (`serving_line`). The on-disk format is unchanged (Q10).
*Rescue* is unchanged: its `sys` node (`/pool/sys`) still browses the
volume named `sys` (`Served::new` gives it to `serve_system`), and it
consumes nothing. Tests: `sumi-kurafs`
`a_restart_serves_again_the_system_the_boot_started_with`; `sumi-kurafs-serve`
`slices_and_the_sys_budget_follow_the_served_system_not_the_name` (and
`version_rules` now serves `sys`); `sumi-proto`
`storage::latch::tests::a_recorded_system_round_trips_and_nothing_else_reads_as_one`;
`sumi-supervise` `latch::tests::only_the_normal_storage_service_gets_the_latch`,
`latch::tests::the_latch_is_writable_only_while_it_holds_nothing`; `kurafsd`
`system::tests` (11: the first start consumes, serves and records; a
restart serves the latched system and consumes nothing, also with another
trial armed meanwhile, and a new boot consumes that one; a new boot after
a consumed trial serves the default; no default serves nothing with the
recreate line, whatever the latch; a broken trial falls back to the
default and records it; read-only; no latch and a damaged latch; a restart
keeps the boot's system when another default is named, and fails closed
for a gone or non-system volume; a missing trial (a record forged on the
disk image, since no tool arms one) falls back to the default and records
it; an empty latch counts only once the probe wrote it, and an unwritable
one consumes nothing; the serving line), `open::tests::sys_and_bin_follow_the_served_system_not_the_name`
(and `sys_and_bin_nodes`: a `sys` volume not served is refused),
`open::tests::a_pool_with_no_default_refuses_sys_and_bin_whatever_sys_holds`
(through `start_system`, with `sys/bin/tool` on the disk; `home` still
served), `sumi-kurafs-serve`
`tests::versions::a_recovery_view_serves_the_system_its_writer_serves`
(on a shared disk, as `conn/recover.rs` uses it),
`rescue::tests::rescue_sys_is_still_the_volume_named_sys`. 26 mutants,
each in a `git checkout-index` copy with its own target directory, all
fail these tests: `system_to_serve_again` without the `NoDefault` check,
falling back to the default for a retained system, a trial role without
the consumed check, serving the default's volume; the tree's `sys` budget
and slices also by name, never set, `serve_system` twice or unchecked;
the `sys` node and `bin` by name; a restart that consumes, a first start
that consumes nothing, no fallback, a start without a latch that
consumes, nothing recorded, a read-only start that consumes, a no-default
pool asked to consume, a damaged latch read as empty, a restart served
the default, the served volume not given to `Fs`; rescue's `sys` not
served; the latch lent to rescue, always writable, writable when
unreadable; a recorded latch with any padding, `set` reading byte 0 only.
11 more of the fix round (verifier Minors and test gaps, after the rebase
onto 6L-3) fail them too: an empty latch never probed, an unwritable one
kept, an unreadable one read as empty, every latch probed; the serving
line always naming `/sys`; only an unusable trial falling back (not a
missing one); a recovery view serving nothing; `bin` and the `sys` node
falling back to the volume named `sys`; a no-default pool serving its
`sys`; the old unrecorded-latch line. `main.rs`'s wiring of the probe to
the latch handle runs only on Sumi and has no host test.
*Second fix round* (spec review I1, I2 and Minors, verifier and quality
Minors, after the coordinator's rebase onto 6L-3): the no-default stop
before the open and its report, cause and access (above); the per-boot
guarantee named (ruling 10 below, `system_to_serve_again`'s docs, K-L1's
headline and K-L2); the latch lent writable once a boot; one line without
a latch; the consume-error path; `Fs::serve_system` documents why it does
not check the volume's kind (rescue serves the volume named `sys`
whatever it is); and `sumi-rt`'s supervisor closes a start's extra
handles when its held job cannot be made. Tests:
`pool::system::tests::the_record_is_read_before_the_open_and_nothing_is_written`;
`decide::tests::start::only_a_record_without_a_default_stops_before_the_open`
(and the `NoSystem` rows of `classify_every_variant` and
`only_device_and_disk_errors_are_transient`); `system::tests` `a_consume_refused_before_writing_hands_off_no_trial_and_serves_the_default`
(a generation that cannot grow, forged on the image),
`a_broken_default_serves_nothing_and_latches_nothing` (a twin and a
missing default), `only_a_pool_with_a_default_is_servable`;
`latch::tests::the_latch_is_lent_writable_once_a_boot`; `sumi-rescue`
`a_pool_without_a_default_system_reaches_rescue_read_only` (and the truth
table with the 16th storage class); `sumi-supervise` `boot::tests` (the
report row and the class); `sumi-proto` `storage::report::tests` (byte 8),
and `kura::tests::rescue::only_known_classes_decode` (16 classes: a one-line
change in a file another candidate edits). 14 mutants of this round, in
a `git checkout-index` copy with its own target directories: 13 fail
these tests (`before_open` never stopping, or stopping on an unreadable
record; `NoSystem` classified as `Damaged`; `storage_of` reading the new
report as ReadOnly; the new class stopped or given another cause; byte 8
not decoding; the latch lent writable to every start; `unservable` always
servable; a damaged latch served as none; a failed consume serving
nothing; `read_install_record` dropping the default; the no-latch line
dropped). One survives as equivalent: `unservable` answering nothing for
a pool with no record, which no build that links `sumi-kurafs` as a
library can open (the stage 6 format always has one; `Pool::open` refuses
an older pool as `PredatesInstallRecord`). `mount.rs`'s call of the probe
and `main.rs`'s stop after the open run only on Sumi: the guest check
compiles them (and a planted type error in the stop fails it), but no host
test runs them.
Not built: `init`'s lending has no host test
(`init` has none; its rules are `sumi_supervise::latch`'s); no guest run;
since 6J-6 the recovery console shows `Cause::NoDefaultSystem` with its
explanation (`rescued`'s banner, K-R4); a default that
is missing or unusable still serves the tree without `/sys` and reaches
rescue as NoSystem after the 30 s wait (ruling 7 asks);
protection of a retained system a start serves: `protected_system`
covers only the default and the trial, so a restart serving a system the
record no longer selects (`SystemRole::Retained`) has no `Busy` guard.
Nothing removes a sealed volume at runtime today (`kurafsd` removes only
homes), but a future cleanup or system removal (6L-3's "removal of a
retained system", 6M) must not remove the system this boot runs.

### Rulings the owner has not yet seen (6L-2b)

Made while building 6L-2b; each is in the code and the tests, and each can
change. Ruling 10 is the exception: the owner accepted it on 2026-12-19.

1. **The per-boot answer lives in `init`**, as a memory object it makes
   at boot and never closes (the boot latch), not on disk (Q10) and not in
   a rewindable volume (a name or file in a rewindable tree must not choose
   the system, K-L2). `init` lends it as a bootstrap handle; it learns
   nothing and speaks no new message. Rejected: passing the uuid as an
   argument (`init` would need a new storage request to learn it), and a
   file plus a boot identity. The holder is chosen by name, as `dispd`'s
   desktop channel is: `DISK_HOLDER` without `rescue`; no config grant.
2. **Write once, enforced by `init`**: lent writable only to the boot's
   first start that gets it and only while all zero, read-only once
   anything is in it and to every later start, so a restarted (or buggy)
   `kurafsd` cannot change the boot's choice, and a restart after a first
   start that recorded nothing cannot start a trial armed since; a latch
   `init` cannot read is lent read-only.
3. **A restart keeps the boot's system whatever the record selects since**
   (another default named, another trial armed: role `Retained`), and
   never swaps in the default or another system under the running boot;
   the new selection waits for the next boot. It fails closed (nothing
   served) only if that volume is no longer one live, committed, attached
   sealed volume; `NoDefault` still comes first. Only homes are removed
   while `kurafsd` runs, so a retained system stays in place.
4. **A restart never consumes**: a trial armed during the boot is for the
   next one. A start without a latch, or with an empty latch it cannot
   write (the probe of zeros fails, as it does for every start after the
   first), consumes no trial and serves the default (`no boot latch
   (<why>): …`), since its choice could not survive a restart; a damaged
   latch serves nothing.
5. **The latch is written after the choice, and proved writable before
   it**: a cut between `consume_trial` and the latch write leaves the
   trial consumed and unlatched, and the restart serves the default
   (fail-safe: the trial counts as failed, as a crash at its start would;
   nothing was served yet, since the choice precedes the publish). A latch
   write that fails after the probe succeeded is the same case, logged. A
   start that serves nothing records nothing either; its restart finds
   the latch empty and read-only and serves the default, with no trial.
6. **A consumed trial that cannot be served falls back to the default in
   the same start**, which is latched (recovery spec "a failed trial
   returns to the previous safe default"), with the line
   `trial not served: …; serving the default system`.
7. **No default stops at the report, before any write** (replaces "NoDefault
   keeps the wire", after the spec review): owner ruling 2026-12-19 says
   such a pool is not served, and serving `/usr`, `/home`, `/etc` and
   `/var` writable (homes made, the record repaired, a guard replayed) was
   serving it. So the start reads the record before anything is written
   (`read_install_record`) and stops with a new wire class,
   `Stopped(NoDefaultSystem)` (detail byte 8), its own rescue cause
   (`Cause::NoDefaultSystem`, which says the disk must be recreated) and
   `Access::ReadOnly` (the pool is intact, so rescue may read it and copy
   files out; nothing is formatted or repaired from that access). Why
   `Stopped` and not `NoPool`: a pool is there, and `NoPool` means none
   was found. A wire `Stopped` is not always `Access::Stopped` (already so
   for `Failed`). A missing or unusable default is **not** stopped this way:
   the tree is served without `/sys` and the boot reaches rescue as
   NoSystem after the second stage's wait; the owner may want those
   stopped at the report too (a cause of their own), which this round did
   not build.
8. **Rescue is unchanged**: `/pool/sys` browses the volume named `sys`
   (nothing runs from `/pool`); it reads no latch and consumes nothing.
   6J-7 or 6M may show the default, or every retained system, instead.
9. **Quiet logs**: nothing for the default served as before; one line for
   a trial served, a retained system, a fallback, no latch (whatever the
   reason: none lent, unreadable, or empty and not writable), a failed
   consume, an unwritten latch, a pool stopped for no default, and every
   case that serves nothing.
10. **Restarts within a boot qualify owner 6L-2 ruling 1.** *Accepted by
    the owner on 2026-12-19 ("Agree with your recommendations") as the
    approved change to 6L-2 choice 1: "A kurafsd restart keeps that boot's
    trial through init's one-boot latch instead of the one-time token." It
    is no longer unseen; it stays here beside the rulings it qualifies.*
    Ruling 1 gives
    a start the `StartedTrial` token so that a consumed trial is not
    served on every start; K-L2 says a caller cannot pass a `Consumed`
    guid or one kept from another start. A restart of `kurafsd` in the
    same boot must serve the system the boot started with (ruling 3), and
    its token died with the process that consumed the trial, so
    `Pool::system_to_serve_again` takes the bare uuid the boot latch holds
    and serves a consumed trial to whoever names it. The guarantee that a
    trial boots in one boot only now rests on the latch: per-boot memory
    that only `init` makes (once per boot, never on disk, gone at reboot),
    lent only to the normal `kurafsd` and writable to one start. The
    engine API is not narrowed further (a token built from a decoded latch
    would be made from the same bytes, so it would add a type, not a
    check); its docs say who may call it. K-L1's headline now reads "never
    served again in a later boot".
11. **A consume refused before its first write serves the default**: the
    trial is not handed off (the recovery spec's "a failed or uncertain
    consume prevents handoff"), stays armed, and is tried at the next
    boot; the default is served and latched. A consume whose write failed
    fails the pool, so nothing is served (uncertain: the trial may be
    consumed on disk).

**6L-4 (engine, built; host only; preview only, no rewind).** The
whole-pool rewind preview (recovery spec "Three different ways back" item
3, "Selections across rewind", "Menu and confirmation"; invariant K-L3).
*Engine* (crates/sumi-kurafs/src/pool/rewind.rs), three functions on a
`Disk`, each opening the newest root and the target read-only, one at a
time, and writing nothing. `rewind_targets(disk)` lists every retained
root but the newest, newest first, each a `RewindTarget` with its
`RootId` (commit number plus a BLAKE3 key derivation over its slot's
bytes, since numbers recur after a rewind), its time and every
`RewindIneligible` reason that applies: `Current`, `Unsupported` (a
`ro_compat` bit this build cannot write, which the writable open
refuses), `BeforeProvisioning { boundary }` (K-L1, Q13),
`Unreadable(OpenError)` (the read-only `open_at` fails: a damaged root),
`DefaultSystem(SystemError)` (K-L2, through 6L-2's `rewind_refusal`) and
`PastPurge`; `RewindTargets::eligible` keeps the rest. A pool that does
not open read-only at its newest root (no pool, a guard that is not
clear, damage) has no targets: the open's own error. `preview_rewind(disk,
&RootId)` previews one eligible root: the retained roots it drops, every
changed volume (`Reverts`, `Removed` when made since, `Restored` when
removed since, a `settings` flag, and `objects`: files and directories
whose items differ, `ChangeCount::Known` or `Unknown`), the accounts whose
`home/NAME` volumes change, `credentials` (`service/accountd` changes),
snapshots lost and restored, the trial selector's `TrialEffect`
(`Disarmed`, `Cleared`, `Unchanged`, from `trial_after_rewind`, the
function 6L-2's `reconcile_rewind` now uses to write it), the in-tree
`Maintenance` records that revert (scrub, conversion, findings, work),
and a `RewindToken`. `REWIND_WARNING` is the warning text. The counts
compare the two volume trees level by level, dropping every subtree both
reach, and read the older root's nodes through the newest root's store
(K1 keeps their chunks mapped), each read checked; a failed read, a node
that is not what its parent says, or more than `CHANGE_NODES` (4096)
reads make the count `Unknown`. *Token.* It binds the pool uuid, the whole
installation record (hashed as its block-77 page), the newest root and
the target; `confirmation()` is `REWIND XXXX-XXXX` (the binding digest's
first four bytes, uppercase hex). `confirm_rewind(disk, &token, typed)`
refuses any other phrase before reading (`Unconfirmed`), then `Stale`
unless the recomputed binding equals the token (checked before
eligibility), then `Ineligible` if the target is refused now with its
identity unchanged, else the fresh preview: 6L-5 calls it, then the
writable `open_at`. *Purge boundary.* Structural: a purge retires every
slot but its final one, so no retained root predates it (tested with a
real purge); the preview also refuses a root lacking a purge trace the
newest root holds, or holding it with another count, which only a disk
outside the `Disk` contract can show; the writable open does not check
traces. Other changes: `Catalogue::trace_marks` (snapshot/spans.rs),
`btree::read_checked`, `Pool::trial_after_rewind` (pool/system.rs,
`reconcile_rewind` refactored onto it, same behaviour). No wire, no
`kura` command, no serve change (unseen ruling 1). No on-disk change: the
format spec is untouched. Tests: `pool::rewind::tests` (14: every retained
root listed newest first with every reason and the writable open
agreeing root by root; a root out of the ring; a damaged twin changing
nothing and a damaged root unreadable, alone and below the boundary; a
real purge leaving only its own root; a missing and a counted-up trace;
exact counts for a changed home, a restored and a removed volume and
`service/accountd`, accounts and credentials, and the rewind selecting
that root; a stale confirmation after a commit, a record changed only in
generation, another pool, the target gone, another default, a default the
target lacks (stale first), the target's trees damaged since
(`Ineligible`), no pool, and six wrong phrases refused with no read;
numbers recurring after a rewind, the new root recording even the old
root's time; the three trial effects equal to what the rewind writes;
snapshots lost and restored, a scrub and a copy policy (a settings change, not
a conversion record) reverting; an
`Unknown` count for a damaged tree; the comparison's budget and its
skipping of shared subtrees; an unknown `ro_compat` bit refusing every
target; every refusal's text), 15 since clean-up wave A added
`the_budget_goes_to_homes_and_services_before_sealed_systems` (the
in-memory pool); every listing, preview and confirmation in them is
checked to write nothing (since clean-up wave A: six previews called
directly were not). Clean-up wave A also made the settings comparison
leave out the snapshot counters (`Room::same_settings`), kept digests of
leaf values instead of the values, and spends the node budget on homes and
services before sealed systems (ruling 11). 49 mutants, run in a `git checkout-index` copy with its own target
directory: R01 no `Current`, R02 `Unsupported` ignored, R03 the boundary
dropped for an unreadable root, R04 `before_provisioning` ignored, R05
the default ignored, R06 no purge check, R07 the purge check by presence
only, R08 the head listed, R09 oldest first, R10 no digest check, R11 the
token without the record, R12 without the head, R14 no typed check, R15
the typed check after the read, R16 a gone target not stale, R17 the
binding unchecked, R19 a refused target confirmed, R20 a refused target
previewed, R21 a lowercase identifier, R22 no dash, R23 a trimmed phrase,
R24 no `Disarmed`, R25 no `Cleared`, R26 `trial_after_rewind` keeping an
armed trial, R27 settings not compared, R28 the settings flag false, R29
restored volumes not listed, R30 removed listed as restored, R31 no shared
skip, R32 the budget unspent, R33 a changed value ignored, R34 one-sided
keys ignored, R35 a read error counted as nothing, R36 `Unknown` as zero,
R37 accounts from any volume, R38 credentials never, R39 the target among
the discarded, R40 snapshots swapped, R41 the scrub not compared, R42
volumes unsorted, R43 counts against the wrong root, R45 the trial effect
from the record instead of the target, R47 refusals before the binding,
R48 a root digest of the slot's time only, R49 traces without their count:
all fail them. Three survive: R13 the pool uuid left out of the digest
(equivalent in stage-6 builds, where every pool has a record whose page binds it), R44 the check that the ring read
again ends at the opened root, and R46 the comparison's level check (both
defensive and unreachable on the host: a disk changing under one
read-only call, a node whose checksum matches but whose level lies). R18,
a second token comparison after the preview, was redundant and removed.
Commands: `cargo test --no-fail-fast -p sumi-kurafs` (the four known
failures only) and `-p sumi-kurafs-serve` (the one known failure only),
clippy and rustfmt on the changed files. Not built: `sumi-rescue`'s rewind
`Confirm` taking `RewindToken::confirmation()` (6J-7, ruling 5; *since
6J-7* `Confirm::rewind` takes only a phrase of that form, and the menu
builds none: 6J-7 unseen ruling 8); the rewind (6L-5: it
must call `confirm_rewind`, then the writable `open_at`, with nothing in
between; the open does not take the token, does not check traces and
runs the ownership validation and the publication-room check that the
preview does not: `open_inner` in crates/sumi-kurafs/src/pool.rs refuses a
writable open as damage when the space map's `publication_room` (the
commit reserve while blocks are excluded) is short), reopen and verify after it, the
menu and its export offer (6J-7; *since 6J-7* the menu can show the list
and the preview read-only, behind the recovery-read switch that is off
pending the owner, and the export offer disabled until 6K-6); no guest
run. The token names no device: the same pool unplugged and plugged back
unchanged, or a byte-identical copy on another disk, is not stale, so the
rescue menu's confirmation target (`sumi-rescue`'s `Confirm`, which 6L-5
builds: 6J-7 builds none) must bind the device.

### Rulings the owner has not yet seen (6L-4)

Made while building 6L-4; each is in the code and the tests, and each can
change:

1. **No wire, no `kura` command, no online operation.** The preview is
   engine functions only, called by the rescue menu (6J-7) directly, as
   6L-3's rescue interface is; rewind is rescue-only, and a list of
   rewind targets online would only invite a rewind the online service
   cannot do. A read-only `kura` listing can be added later if the owner
   wants one. *Superseded in part by 6J-7 unseen ruling 3:* the menu has
   no disk, so the rescue `kurafsd` answers a read-only rescue request
   (`kura::rescue::RewindAsk`, only with the recovery read, 6J-7 ruling
   19); still no `kura` command and nothing online.
2. **Refused roots are listed with their reasons**, every reason that
   applies; only eligible roots preview. The spec says "Enumerate only
   eligible retained commits": this reads `RewindTargets::eligible` as that
   list and keeps the refused ones beside it, so the menu can show why a
   commit is not offered. Owner ruling Q3 (later actions "shown disabled
   with a reason") names the rewind action, not refused roots; listing them
   is the implementer's reading. The newest root is not
   listed; asked for, it is `Current`.
3. **A root is its number plus its slot digest**, and a preview is asked
   for that pair: a number that recurred names another root, `Stale`.
4. **The confirmation binds the pool uuid, the whole installation record
   (generation included), the newest root and the target**, like 6L-3's
   choices bind the record. Not bound: the device's health and ledger, the
   other retained roots, the disk's readability. A target whose trees
   became unreadable with its identity unchanged is `Ineligible`, not
   `Stale`; a pool that changed is `Stale` even when the change also made
   the target ineligible.
5. **The typed phrase is `REWIND XXXX-XXXX`**, four digest bytes in
   uppercase hex, matched exactly (nothing trimmed, no case folding),
   checked before any read. Its 32 bits only guard typing; the whole
   binding is compared, so a collision cannot select another root.
   **It replaces 6J-2's rewind phrase.** `sumi-rescue`'s `Confirm`
   (crates/sumi-rescue/src/confirm.rs) defines rewind as `REWIND` plus the
   pool's short id (`Target::short_id`), and 6J-2 left "the target's
   preview identity (rewind root, format extent)" open for 6L. This ruling
   answers that for rewind: the code names this preview (pool, record,
   newest root and target), not a pool or a root as listed, so it changes
   whenever the preview changes, which a pool id cannot. 6J-7 must build the
   menu's rewind `Confirm` from `RewindToken::confirmation()` and show the
   target's commit number, its `RootId` digest and the pool beside the
   code, so the operator sees what the code stands for. The other choice,
   for the owner: keep 6J-2's `REWIND <pool short id>` and compare the
   token behind it, which names the pool the operator recognises but not
   the preview. *6J-7:* `Confirm::rewind` takes only the engine's form; the
   `Confirm` itself and the commit, digest and pool beside the code are
   6L-5's (6J-7 unseen ruling 8).
6. **The purge boundary is the ring's**, plus a trace check stricter than
   the writable open (which does not look at traces); 6L-5 inherits it by
   calling `confirm_rewind` first.
7. **Counts are of objects whose items differ** (files and directories,
   each once), not of bytes or names; at most 4096 node reads per
   preview, past which, and on any failed read, a count is `Unknown`. No
   file names are shown.
8. **Accounts are named only from `home/NAME` volumes**; account records
   inside `service/accountd` show as `credentials` only, since their
   format is `accountd`'s, not the engine's.
9. **Maintenance shown is what lives in the trees** (scrub progress,
   conversions, integrity findings and the fault mark, resumable history
   work), which reverts with the root. Nothing outside the trees is tied
   to the discarded history but the trial selector (shown, and written by
   the rewind) and the purge guards (a guard that is not clear refuses the
   open, so there is no preview); the ledger is physical and stays.
10. **The preview does not consult the storage report.** It needs a
    read-only open of the newest root, so a Stopped pool has no targets;
    a ReadOnly or Degraded pool is previewed, and the menu (6J-7) must not
    offer the action unless the access allows a write (a rewind releases
    blocks, which the status table forbids from incomplete evidence). The
    writable open's ownership validation is not previewed: an eligible
    root may still be refused there.
11. **The node budget goes to homes and services first** (clean-up wave
    A). The comparison counts changed volumes in this order: every volume
    that is not a sealed system, then the sealed systems, each group by
    volume id, so a large system refresh makes a system's count `Unknown`
    before it makes an account's. Before, it went by volume id alone, and
    sealed systems (made first) took the budget first.
12. **Settings leave out snapshot numbering** (clean-up wave A): a volume's
    `settings` flag compares its copies, policy generation, limit, reserve,
    warning, flags and key slot (`Room::same_settings`) and its kind, not
    its snapshot counters, so a snapshot taken since the target no longer marks
    its account or `credentials` with no file changed.

Exit when trial failure leaves the prior default available and no rewind
can reintroduce a purged or ineligible root.

## 6M · Provisioning and installation · R05, R06

- [ ] Define trusted media verification and payload compatibility fixtures.
  Reject missing, corrupt and wrong-architecture sources before writing.
- [ ] Replace `seed_of` credential dependency in `xtask/src/image.rs` and
  `xtask/src/kura.rs`. Integrate console creation with `accountd`. Inspect
  final ESP and boot module. Test interrupted setup and missing live accounts.
- [ ] Exercise preserving reinstall and separately confirmed erase-and-install.
  Cut through staging, activation and initial account publication. Verify
  preservation of user files, service state and compatible snapshots.

6M-1 trusted installation-media manifest (recovery spec "Installation
media"; owner rulings Q14-Q16 of 2026-12-19; invariant K-R1): the `no_std`
crate `crates/sumi-install` holds the manifest of a build's sealed system
content, a format version, the build's identity (architecture and a
printable label) and one entry per `sys` file (path, mode, size, content
digest), sorted by path bytes, with one byte form: `Manifest::encode`, and
`Manifest::decode`, which refuses every other byte string with a typed
`ManifestError` (truncation, magic, a version other than 1 before anything
after it is read, architecture, the reserved byte, the label, bounds of 4 MiB
and 16 384 entries, an empty list, path rules, modes beyond `0o777`, order,
duplicates, a file that holds files, an overflowing total, trailing bytes).
The manifest digest is BLAKE3 keyed `org.sumi.install.manifest.v1` over the
bytes, a content digest BLAKE3 keyed `org.sumi.install.content.v1` (the hash
of the pool's checksums; no new crypto crate). `Pin` is the file the boot
module is to carry as `etc/install.pin` (`sumi install pin 1`, `arch`,
`manifest <hex>`, strict);
`verify_manifest(bytes, &pin)` compares the digest before decoding, names a
claimed wrong architecture from the untrusted header only as the reason for
its refusal, then decodes strictly and checks the architecture;
`verify_entry` and the streaming `ContentHasher` check a file's length, then
its digest; `identify` reads a header without trust for display. The media
layout constants are `install`, `manifest` and `sys/<path>`. xtask's
`install::manifest_of` builds the manifest from the same `SysFile` list
`sync_sys` writes (`Image::sys`), naming the path it refuses, and
`install::pin_file` makes the pin as a ramdisk made file. Tests: 28 in the
crate (round trips, the fixed byte form, sorting and canonical order,
duplicates, files that hold files (also among 3 800 deep folders), path,
mode, label and header rules, a
version from the future, truncation at every length, trailing bytes,
bounds, digest mismatches, every single-bit flip of a manifest refused by
its pin, both wrong-architecture cases, a pin of malformed bytes, entry
tampering, streamed content, separate digest contexts, pin round trips and
strict pin files, and 300 random manifests with 20 random damages each that
must be refused or re-encode identically and never verify), 4 in xtask
(the image build's own `sys_files` output, aliases included); 24 mutants
(accepted duplicates, unchecked order, no file-holds-files check, the first
folder only, a mode bound off by one, `..` allowed, empty components,
control characters, trailing bytes, any version, the reserved byte, no
digest check, no architecture check after a match, no size check, one
digest context, a wrapping total, extra pin lines, uppercase pin hex, no
sort, a control character in the label, an unbounded `identify`, no
wrong-architecture hint, swapped xtask architectures, dropped modes) all
fail them. Not wired into the image build in 6M-1: 6M-1b (below) packs the pin into the
boot module once `sys` is final before the ramdisk (today the ramdisk is
packed first, and the pressure image adds to `sys` afterwards), with a host
test and a guest check that the boot module's program set stays the early
ten. The rest of 6M: 6M-2 retires the seed path, 6M-3 provisions the first
administrator at the console, 6M-4 writes media, reads it in rescue and
stages and selects a preserving reinstall, with payload compatibility (the
pool's format and its account and service schemas checked against the
payload before a write, an incompatible preservation refused, fixtures for
both), 6M-5 is erase-and-install, and 6M-6 writes the journey harness and
the 6N campaigns (not run here).

6M-1b the pin in the boot module (owner ruling Q14; invariant K-R1): the
image build now settles `sys` before it packs the ramdisk. `compile_with`
(x86) and `arm_contents` (AArch64) make `sys` first (`sys_files_for`, the
6L-3b system manifest `etc/system` included), then call `boot_module`,
which adds any test files the image is given (`extra`: each at a path
`sys` does not hold, the whole within the version budget, and only for a
build that holds `sys`), then, for a build that holds `sys` on Kura
(`holds_sys`), packs into the ramdisk the made file `etc/install.pin`, the
pin of `install_manifest` of that final `sys` (labelled by
`install_label`, `sumi <architecture> <ramdisk>`). The pressure image's
Kura test client (`bin/kuraqual`) is built first and handed to the build
as such a file (`test_image_adding`, `ArmImages::compile_adding`), so its
pin covers the client. Nothing reads the pin on Sumi yet but `checker`
(6M-4's rescue media reader will). Tests (xtask):
`image::tests::the_boot_module_pins_its_own_sys` (both architectures: the
boot module's pin verifies the manifest of the returned `sys`, the added
file included, and not that of `sys` before it was added; the manifest
describes every file; a change to any file's bytes, mode or path, the
added file's included, gives a new pin, all distinct; a build without
`sys` gets no pin and no added files; an added path `sys` already holds
and added code over the version budget are refused) and
`the_pin_adds_no_program_to_the_boot_module` (the shipped x86 boot module
packed from the program table with and without the pin differs only by
`etc/install.pin`, which parses; its `bin/` is still the early ten and the
rescue set, plus the GPU driver on a VirtIO GPU build, as
`user::tests::boot_module_is_the_early_set` pins in the table). Guest
check, written but **not run, queued for a guest run**: `checker` (login,
fude and Doom images) reads `/boot/etc/install.pin` at start with
`sumi_install::Pin::decode` and logs `install pin parses: arch <name>`, or
`FAILED: install pin: …` (a fail-on line of those boots); the login boot
(`LOGIN_BOOT`) waits for the first. 15 mutants of the pin and the order
(the pin made before the added files, no pin, a pin without `sys`, the
ramdisk packed without it, a pin of the first file only or of all but the
last, added files dropped, allowed without `sys` or twice, no budget
check, a label without the ramdisk, the other architecture's manifest,
the pin at another path, modes dropped from the manifest, a second pin
file) all fail them. Two glue mutants survived the host tests, as the
builds they change need the kernel and the guest toolchains: `compile_with`
or `arm_contents` telling `boot_module` that the build holds no `sys`
(so no pin). Clean-up wave A (6M-1c) removed that input: `boot_module`
decides `holds_sys(which, ktest)` itself, and
`the_pin_adds_no_program_to_the_boot_module` asserts that the Normal build
without kernel tests carries a pin. What still needs the kernel is the
`ktest` each build passes; the queued guest check covers it for the login
image on the architecture it boots, and the shipped image's pin has no
guest check. 6M-1c also made the pressure image's glue host-testable
(`with_client`, `image_of`, `check_pinned`;
`the_pressure_image_s_client_reaches_sys_under_the_pin`), runs the image
checks on added programs of `bin/` inside `boot_module`
(`pie::check_image_bytes_for`), names the image in every refusal that
comes through it, and ties `INSTALL_PIN_PARSES` to `checker`'s log line
(`the_install_pin_line_is_the_one_checker_logs`).

### Rulings the owner has not yet seen (6M-1b)

Made while building 6M-1b; each is in the code and the tests, and each can
change:

1. **The pressure image's client comes before the pin, not out of the
   manifest.** It is added to `sys` before the boot module is packed, so
   the pin is that of the `sys` the image's disks get (`sync_sys` writes
   `Image::sys`). Excluding it would make a second meaning of "the build's
   `sys`" and leave a pin that the image's own disk content does not match;
   the image is a disposable test image either way.
2. **Only builds that hold `sys` on Kura carry a pin** (`holds_sys`: the
   shipped, login, Doom and desktop builds, never a kernel test build or
   the services, consoles and Kura boots). The others have no sealed
   system to reinstall. The AArch64 boot check's hand-made scratch `sys`
   boots a kernel test ramdisk, which carries none.
3. **The label is `sumi <architecture> <ramdisk>`** (such as `sumi x86_64
   normal`), with no commit or date. It only informs (K-R1); the digest
   already tells builds apart, and a fixed label keeps the pin a function
   of `sys` alone. Showing which build made a medium can come with 6M-4's
   display.
4. **Ramdisks rewritten after the build keep their pin.** The shutdown
   test image (its `services.conf`) and the SDK bundle (its application)
   change only the ramdisk, never `sys`, and copy every other entry, so the
   pin still names their `sys`. Two test boots do edit `sys` after the
   build and sync it to the disk, so in those boots the disk does not
   match the pin: `sdk::acceptance::check` (xtask/src/sdk/acceptance.rs)
   and `alias_reboot_check` (xtask/src/main.rs). 6M-4 must not assume that
   the disk always matches the pin in tests.
5. **The guest check is `checker`'s,** in the images that hold it (login,
   fude, Doom), with the strict reader on Sumi itself; `checker` now links
   `sumi-install`. The shipped boot module is not booted with a check of
   its pin.
6. **The program set is checked on the host only.** The plan asked for a
   guest check that the boot module's program set stays the early ten; the
   closest check written is the host test that packs the shipped boot
   module from the program table with and without the pin. No guest test
   lists `/boot/bin` of the shipped image. Why the host: a guest lister
   would itself add a program to the shipped boot module, the thing it
   checks; and the host test compares the packed archive with and without
   the pin entry by entry, so it is exact. It covers x86 only; AArch64's
   set is checked through the program table in
   `user::tests::boot_module_is_the_early_set`.

Exit through the full R06 keyboard journey on both targets. No recreation
of a lost administrator on an existing installation.

### Clean-up wave A (2026-12-20)

Minor review findings of 6L-3, 6L-3b, 6L-4 and 6M-1b (6M-1c), and the
owner's acceptance of 6L-2b ruling 10, fixed after those steps landed;
host only, no guest run. Each fix is described beside its step above.
Rulings the owner has not yet seen, made in this wave (each can change;
the first five and the eighth are written beside the rulings they amend):

1. **An unreadable system manifest is damage** (`DAMAGED`, not
   `INCOMPATIBLE`; 6L-3b ruling 9, amended): a scrub may find and repair
   it, so "not made for this system" would mislead.
2. **`Pool::compatibility` is crate-internal** (6L-3b ruling 11, amended):
   it trusts its caller to pass one usable sealed volume, which every
   engine caller has checked; the host reads the check from
   `Pool::systems`. A doctest pins that outside code cannot call it.
3. **A restart checks no role** (6L-3b ruling 5, revised 2026-12-20 on the
   coordinator's direction, to follow the owner-accepted 6L-2b ruling 10).
4. **`(no volume, or name not shown)`** for an unusable default or trial
   with an empty name (6L-3 ruling 12, amended).
5. **The rewind preview's node budget goes to homes and services first,
   and settings leave out snapshot numbering** (6L-4 rulings 11 and 12).
6. **Added programs are checked as `sys`'s own** (6M-1c): `boot_module`
   runs the image checks (`pie::check_image_bytes_for`) on every added file
   with an execute bit, which look at `bin/` only, so an added file with
   an execute bit elsewhere is not checked. Unlike `sys_files_for`, which
   checks every program it puts in `bin/`, an added file in `bin/` without
   an execute bit is not checked either (a code fix is left to a later
   wave).
7. **The pressure image checks its own glue at build time** (6M-1c):
   `pressure_image` fails unless the image's `sys` holds the Kura client
   and its boot module carries the pin of exactly that `sys`
   (`with_client`, `check_pinned`), so the glue no host test reaches is
   checked on every such build.
8. **Refused trial choices stay visible in the rescue menu** (6L-3 unseen
   ruling 14, written beside the 6L-3 rulings): an extension of owner
   ruling 3, which names later actions.

Tests added: xtask `image::tests::the_pressure_image_s_client_reaches_sys_under_the_pin`,
`tests::the_install_pin_line_is_the_one_checker_logs`, and new cases in
`the_boot_module_pins_its_own_sys` (an added program that is not
position-independent or is for the other architecture, added data, a
manifest the added files make impossible, each refusal naming the image)
and `the_pin_adds_no_program_to_the_boot_module` (the Normal build without
kernel tests carries a pin; the count from the early set and `RESCUE_SET`);
`sumi-kurafs` `pool::compat::tests`
`arming_judges_compatibility_after_the_record_s_rules`,
`a_read_error_on_the_manifest_itself_is_unreadable_read_only_or_writable`
and `a_restart_serves_its_latched_trial_without_a_second_check` (a latched
trial served after the pool gained a ro_compat bit its manifest lacks, while
the start's check still refuses it; an unusable latched trial serving
nothing), `pool::rewind::tests::the_budget_goes_to_homes_and_services_before_sealed_systems`,
a snapshot no longer marking settings, accounts or credentials, and the
`compile_fail` doctest on `Incompatibility`; the serve, `kura` and xtask
staged-build tests updated. 30 mutants, run in a `git checkout-index` copy
with its own target directory, all fail them: `boot_module` ignoring
`ktest` or forcing `holds` either way (3); `image_of` keeping `sys` always
or ignoring `ktest`, `with_client` skipping its `sys` check or
`check_pinned`, `check_pinned` accepting a pin without `sys`, `sys` without
a pin, or a pin that does not verify (7); no image check on added
programs, or the check on data instead of code (2); the budget and
manifest errors without the image's name (2); `checker`'s line drifting
from `INSTALL_PIN_PARSES` (1); the damage wording dropped from
`TrialRefusal` and `SystemError`, serve answering `INCOMPATIBLE` for an
unreadable manifest, `kura` printing it as "not made for this system" (4);
`Pool::compatibility` public (1); compatibility judged before the
record's rules in `arm_trial` or `trial_refusal`, a restart re-checking a
trial, a restart serving an unusable latched system (4); settings
comparing the snapshot counters, the budget spent by volume id, values
compared by an empty digest, the budget argument ignored (4); `kura`
saying "cannot be tried" for a started trial, its name rule ignoring
whether the row is a pointer (2). `sumi-rt`'s `INCOMPATIBLE` name has no
host test (`sumi-rt` builds only for Sumi; `cargo check` passes), and
`pressure_image` itself, which needs the guest toolchains, is reached on
the host only through `with_client`. Commands: `cargo test --no-fail-fast
-p sumi-kurafs` (the four known failures, which fail at cf3a3e71 too),
`-p sumi-kurafs-serve` (the one known failure), `-p xtask` (one known
failure, `kura::tests::sync_retries_when_full`, failing at cf3a3e71 too),
`-p sumi-proto`, `kurafsd` and `tools` host tests, the `sumi-kurafs`
doctests, clippy on the changed crates (no new warning), and the guest
`cargo check` of `kurafsd`, `tools` and `checker`.

Not changed: the `put_manifest` test helper is now one copy per crate
(`sumi-kurafs`, `sumi-kurafs-serve`, `kurafsd`), since a crate's test
helpers are not visible to another crate's tests; `kurafsd`'s rescue tests
use its system tests' copy.

### 6M-2 · Retire the seed path (2026-12-20)

Recovery spec "Retire seed_of…" and "First boot"; invariant K-R6 (new), A1
and the K-R3 note (amended). The first half of the checklist item "Replace
`seed_of` credential dependency…": the console creation, interrupted setup
and fresh-install parts are 6M-3's.

No boot module or ESP holds account files or hashes, on either
architecture, the rescue set included. `image::made_files` (only the
accounts) and `boot_module`'s `made` parameter are gone; `ramdisk_for`
keeps `made` for the installation pin alone. xtask makes each image's
accounts for its source on the Mac (`accounts::files_for`, formerly
`ramdisk_files`; `source` and ruling K10 unchanged) and keeps them in its
memory as the image's seed (`image_of` takes them; `Image::seed`), with the
boot module's `console.conf` (`console_conf_of`); `make_image`/`write_seed`
write them straight into each new pool xtask makes, as before. `seed_of` is
deleted; `normal_seed` (`kura-image`) reads `conf/accounts.local` of its
root directly. `Image::shutdown_test` keeps its seed; the AArch64 launch
computes the accounts beside `arm_files`, and its boot check builds a
root-alone seed directly. A fail-closed guard, `check_no_accounts`, refuses
an entry `etc/passwd` or `etc/group`, anything under `private/` (the folder
included), any entry whose bytes hold a whole Argon2 PHC string
(`holds_a_hash`: `$argon2id$`, `$argon2i$` or `$argon2d$`, a version
`v=<digits>$` or none (the old form), one or more comma-separated
`name=value` parameters (`m`, `t`, `p`, `keyid`, `data`), a salt and a hash
in base 64; review round 1 narrowed it from any `$argon2`, so a hashing
program in a boot module, once 6M-3 puts one there, passes, and round 2
widened the parameters and the old form), or an archive that does not
read; it runs on what `ramdisk_for` packs (either architecture), in
`Image::shutdown_test`, in `assemble` before anything is written, and in
`write_initrd`, the one writer of every ESP's ramdisk (`assemble`, the
AArch64 boot check, launch and kernel-test boots in `arm_boot.rs` and
`gpu/check.rs`): it writes a new file of its own at mode 0600 in the same
folder and renames it over the old one, so the ramdisk is never a part
(review round 2), and touches nothing when refused.
(Before adding the byte scan, the built `user-std`, `user`, Fude, C and
kibi binaries of the main checkout were scanned: only `accountd`, which
lives in `sys`, holds `$argon2`.)

On Sumi `accountd` starts only from its storage's record
(`store::start`, host-tested; `load` is now a test view of it): none of
the four files, after the start's recovery, is `StartError::NoRecord`, exit
6 with `no account record in /var/private/accountd: not a first boot`
(`store::start_failure`, `NO_RECORD_EXIT`), so `restart = always` restarts
it until `init` gives up and starts the recovery console for missing
accounts (6J-5, owner ruling Q5); part of a record is exit 5. No
`private:hashes`, no `/boot` read (`load_boot` and `read_private` removed);
without the `storage` handle it exits 1, and the handle is a plain
`Handle` in the server (review round 1). `grants = private` left the three
system configurations (`user/conf/services-system.conf`,
`user/testconf/login-system.conf`, `user/testconf/desktop-system.conf`).
`kurafsd` reads homes and alert administrators from the pool's `etc` only
(`etc_text`), and Fude reads `passwd` and `group` from `/etc` only (brush
patch 22; 6M-2 choice 15).

Guest check, written but **not run, queued for a guest run**: the boot
`normal-noaccounts` (`NORMAL_NOACCOUNTS_BOOT`, `normal_noaccounts_fail_on`,
`no_accounts_boot_check`): the shipped image on its `boot_files` disk with
the record's four files removed (`kura::remove_account_record`, which
refuses any disk outside each guest's `boot_parent`, `target/sumi/boots/`
and `target/arm-boots/`, compared by whole components, or a path with `..`);
it waits for the pool, `accountd`'s no-record line, `boot: rescue
(AccountsMissing)`, the teardown, the switch in place and `boot: rescue for
AccountsMissing, access `. It runs through `qemu::run_until_tolerating`
with one ending tolerated, `qemu::Tolerated { parent: "init", name:
"accountd", cause: "exited with 6" }`: `init`'s lines `accountd crashed
(exited with 6)…` and exactly `gave up on accountd`
(`qemu::ends_a_tolerated`) pass the global `" crashed ("` and `"gave up on
"` entries, which stay for everything else (review round 1, D1: round 0's
list kept `" crashed ("` and would have failed at `accountd`'s first exit;
round 2 narrowed it from any crash of `accountd` under any tag to that
exit under `init`'s). The rescue line does not fail it either, while
`accountd` crashing any other way (`killed by 14`, `exited with 5`), the
same lines under another tag, another service's crash or give-up,
`accountd … (from storage)`, `from /boot`, the "restart holding Shift"
line, a rescue for Blank and every other normal-boot failure do.
Every other boot's lines are unchanged (the same record, written directly:
`accountd  … (from storage)`); `verifytest`'s "hashes hidden" step is kept.

Tests: xtask `image::tests::no_ramdisk_holds_accounts` (every ramdisk but
the graphical one, which needs Suzuri and runs the same check at every
build, on both architectures, local or not),
`check_no_accounts_refuses_each_kind`,
`check_no_accounts_refuses_an_unreadable_archive`,
`the_hash_scan_takes_only_whole_hashes`,
`write_initrd_writes_owner_only_and_refuses_accounts` (round 2: by rename,
a stale temporary replaced, the same file when refused),
`every_ramdisk_is_listed_once`,
`shutdown_test_refuses_accounts`,
`assemble_refuses_accounts_before_writing`,
`the_seed_comes_from_the_source_not_the_ramdisk` (replaces
`the_seed_is_the_images_files`), `shutdown_test_keeps_the_seed`,
`normal_seed_reads_the_owner_file_of_its_root` (a fixture root, never the
checkout's `conf/`), the pressure test's no-account assertions
(`the_pressure_image_s_client_reaches_sys_under_the_pin`),
`the_ramdisk_holds_the_accounts_files` removed;
`kura::tests::the_account_record_is_removed_only_from_a_test_boot_s_disk`;
`tests::the_no_accounts_boot_goes_to_rescue_for_missing_accounts` (the
script, its order and fail-on lines, the line tied to `accountd`'s source,
and replays through `qemu::replay_tolerating` on both guests: a log with
five `accountd crashed (exited with 6)` lines, `gave up on accountd` and
`init`'s rescue lines passes; the same log with another service's crash or
give-up, `gave up on accountd2`, `gave up on xaccountd`, `xaccountd
crashed (…`, `accountd2 crashed (…`, `accountd` killed or exiting with
another code, its lines under `logind`'s tag or with no tag, a start from
storage or a rescue for Blank fails);
`qemu::tests::run_until_tolerating_passes_only_the_tolerated_ending` (the
real run path, a `sh` printing the lines: the tolerated crash passes,
`killed by 14` fails); accounts tests moved to `files_for`;
brush `users_reads_etc_first`; accountd
`store::tests::start_without_a_record_is_no_record`,
`start_with_a_marker_finishes_then_reads`,
`a_partial_record_is_an_io_error`; sumi-config `accountd_is_configured` (no
grant; no shipped node holds `private`). Every test account is generated
(`carol`, root alone, the committed fixture); no test reads
`conf/accounts.local`. Round 0: 22 mutants, run in a `git checkout-index`
copy with its own target directory, all fail them: the guard skipping the
packer, `private/` files, the `private` folder, `etc/group` or the hash
scan, `assemble` skipping it (6); `image_of` ignoring its accounts,
`console_conf_of` reading another path, `shutdown_test` re-seeding root
alone, `normal_seed` seeding root alone, `files_for` ignoring the owner's
file (5); `store::start` taking no record for an empty one or part of a
record for none, exit 5 for no record, strays kept (4); the record removal
leaving `hashes`, taking `..` paths or any disk under `target/sumi` (3); the
no-accounts boot failing on the give-up or not waiting for the no-record
line, `accountd`'s line drifting from the script (3); `grants = private`
back in the shipped second stage (1). (In the copy, which is no Git
checkout, `image::tests::build_info_has_a_short_commit_and_a_date` fails on
every run, mutant or not; it passes in the worktree.) Review round 1:
21 more, in a fresh copy, all fail them: the no-accounts boot ignoring
the tolerated list, matching `accountd`'s crash line anywhere in a message
or its give-up line by prefix, not tolerating the give-up, or dropping the
global crash or give-up entry (6); the hash scan taking any variant, no hash
field, the `$argon2` mark alone, empty digits, or no `p=` (5);
`write_initrd` skipping the check, writing mode 0644, or removing the old
file before checking (3); `shutdown_test` skipping its check, an unreadable
archive passing (2); the record removal's guard comparing strings or knowing
only the x86 folder (2); Fude reading `/boot/etc/passwd` again or never
falling back at all (2); `grants = private` back in the desktop second stage
(1). Review round 2: 18 more, in a fresh copy, all fail them: the tolerated
ending not checking the tag, the cause, or the `)` after it, taking an
untagged line, `run_until_tolerating` handing on no list, the cause widened
to any exit (6); `write_initrd` writing in place, a temporary not 0600, a
stale temporary kept, the check after a temporary is made, the temporary
left behind (5); the hash scan requiring `v=`, taking one parameter only,
values of digits only, no `+` or `/` in salt and hash, the first mark only,
an empty parameter value (6); `EVERY_RAMDISK` listing a ramdisk twice (1).
Not reached by host tests: the build glue that needs the kernel and guest
toolchains (`compile_with`, `arm_contents`, `ArmImages::compile_adding` and
the AArch64 launch passing their account source, and the AArch64 calls of
`write_initrd`), `accountd`'s `program.rs` (Sumi only; its decision is
`store::start`'s), and `kurafsd`'s `etc_text` (guest only): the guest `cargo
check` covers them, and a wrong source shows as other accounts, never as
accounts in a boot module. Commands: `cargo test -p xtask` (one known
failure, `kura::tests::sync_retries_when_full`, failing at faa94e08 too),
`cargo test -p sumi-config`, `cargo test --manifest-path user-std/Cargo.toml
-p accountd` and `-p kurafsd`, clippy on xtask (no new warning), rustfmt on
the changed lines, the guest `cargo check` of `accountd`, `kurafsd`,
`checker` and `verifytest`, `cargo +1.98 test -p brush-core --lib sumi_etc`,
`cargo +1.98 clippy -p brush-core --all-targets -- -A
clippy::too_long_first_doc_paragraph` (clean) and the guest `cargo check` of
`brush-core` and `brush-builtins`. **No guest boot of this candidate has
run:** the whole boot suite is owed on both architectures,
`normal-noaccounts` included, and with it the first `check_no_accounts` scan
of real built programs.

### Owner workflow change (6M-2)

- **Today:** the owner makes or recreates the run disk with `cargo xtask
  kura-image --fresh` (`--arch aarch64` for ARM) and copies
  `target/sumi/kura.img` to `run/disk.img`; `cargo xtask run`, `build`,
  `screenshot` and `desktop --login` read `conf/accounts.local` as before.
- **Instead:** the same commands, unchanged. `kura-image`, `desktop
  --login`, `screenshot` and the AArch64 build disk write the owner's
  accounts straight into the new pool; `run` and `build` still read and
  check the file (6M-2 choice 11, unseen) but put nothing of it in the boot
  module or on the ESP. One visible difference: a run disk whose account
  record is lost goes to the recovery console ("account records cannot be
  read") instead of silently getting the image's accounts back.
- **Why:** the recovery spec forbids account seeds or hashes in any ESP or
  boot module, and forbids treating a missing account database as a first
  boot. No step of the owner's changes. Build files written before 6M-2
  (the shared ESPs under `target/sumi/`, until the next build replaces
  them, and old test boot folders) still hold the hashes of their time;
  xtask deletes none of them (6M-2 choice 13, unseen).

### Rulings the owner has not yet seen (6M-2)

Made while designing 6M-2. The owner was not asked about 6M-2; these
choices rest on the owner's standing instruction, "use the defaults for
anything not answered", and the coordinator, who approved the design note
with every choice at its default, was told the owner's commands stay the
same. Choices 1–14 were in that design note; 15 and 16 came from review
round 1 and 17 from review round 2, and were not in the note the
coordinator approved. Each is in the code and the tests, and each can
change:

1. **The seed is built in memory at compile time from the image's account
   source, never from the boot module;** the names `Seed`, `write_seed`,
   `normal_seed` and `root_seed` stay, `seed_of` goes. Every command reads
   and refuses exactly as before, and the diff stays small in `kura.rs` and
   `main.rs`, which 6K-1 also touches; a rename can come in a clean-up wave.
2. **`console.conf` still travels in the boot module and is read back out of
   it** (`console_conf_of`): it is configuration, not credential data, and a
   new disk's `/etc/console.conf` stays byte for byte the image's (its
   resolved time zone).
3. **`made_files` and `boot_module`'s `made` parameter are removed:**
   accounts were their only content, and a parameter left empty invites
   putting them back.
4. **`accountd` exits 6 on a storage with no record, 1 without the storage
   handle; no fallback anywhere:** the spec's "Remove the empty-storage
   fallback" and "Never … treat a missing existing database as first boot";
   the rescue after the give-up exists already (6J-5, Q5).
5. **`grants = private` leaves the configurations, but `Grant::Private`
   stays** in sumi-config, `init`, `supervise` and `sumi-bootfs`, unused: a
   small blast radius, and a general mechanism a later service secret may
   use. A1 says no shipped node holds it.
6. **`kurafsd`'s `/boot/etc` fallback is removed:** nothing provides `/boot`
   accounts any more, and a live reader would invite them back; every pool
   xtask makes has `etc/passwd` and `etc/group`.
7. **The fail-closed guard runs where boot modules are packed and written**
   (`ramdisk_for`, `assemble`, `Image::shutdown_test`, the AArch64 launch
   and boot check): the kernel-dependent build glue has no host test (the
   6M-1b lesson), so the build itself refuses.
8. **The ESP's ramdisk stays mode 0600 and the AArch64 folders 0700,** only
   their comments change: defence in depth costs nothing.
9. **`normal-noaccounts` is written and queued, not run;** its record is
   removed by a host helper that refuses any disk outside the test boots'
   folders. The plan asks to "Test … missing live accounts"; 6M-1b set the
   precedent for queued guest checks.
10. **`verifytest`'s "hashes hidden" step stays:** a regression guard for A1.
11. **`run` and `build` still read and check `conf/accounts.local`** (the
    graphical `run` still needs a non-empty one), though they make no disk:
    the owner's commands stay as they are. The alternative is to skip the
    read for commands that make no disk.
12. **Part of a record (one of the four files but not all) is exit 5, not
    "no record":** damage, not absence. (`passwd` missing beside the others
    was "no record" before 6M-2, when a fallback followed; with none, the
    stricter reading is the safe one.)
13. **Old build files that still hold hashes are not deleted
    automatically:** xtask never deletes the owner's files; the report says
    so.
14. **xtask writes no completion evidence in 6M-2:** 6M-3 defines it and
    must make `write_seed` write it too; the recreation of every pool at the
    Stage 6 merge (6L-1) means no pool is left without it. *Delivered by
    6M-3a:* `make_image` marks every pool it seeds provisioned once its
    accounts are committed (6M-3a, "xtask").
15. **Fude's `/boot/etc` fallback for `passwd` and `group` is removed (brush
    patch 22), the one for `console.conf` kept** (review round 1): the same
    reason as choice 6; `console.conf` is configuration and still in the
    boot module. In the recovery console, whose view has `/pool/etc` and no
    `/etc`, Fude knows no account or group by name and shows ids as
    numbers, as it already did once the boot module held no `passwd`. The
    alternative, keeping the dead fallback, would read accounts from `/boot`
    again the day a boot module held them.
16. **The no-accounts boot tolerates one ending of `accountd`, not a service
    list** (review rounds 1 and 2): `qemu::run_until_tolerating` passes
    `init`'s `accountd crashed (exited with 6)…` and exactly `gave up on
    accountd`, and keeps the global crash and give-up entries for everything
    else, so `accountd` crashing another way, and a service that falls over
    because `accountd` is gone, still fail the boot. If the first guest run
    shows such a dependant (for example a login service that exits without
    `/svc/accounts`), it is a finding, not a list to widen silently.
17. **The owner's persistent run disk made by `kura-image` is a development
    pool that xtask provisions until 6M-3** (review round 2): the recovery
    spec lets development fixtures inject isolated accounts directly into
    disposable pools, and the run disk is kept, not disposable; but no
    console provisioning exists before 6M-3, so without this the owner's
    disk would have no account at all. 6M-3's fresh-install state and
    console creation replace it; the owner recreates the disk at the Stage
    6 merge anyway (6L-1). *Revisited by 6M-3a ruling 10:* the run disk is
    still seeded by default, pending owner question Q1 (`kura-image
    --first-boot` is optional), and seeded pools are now marked provisioned.

### 6G-R · Fixes from the first AArch64 guest run (2026-12-20)

**What failed.** The first `cargo xtask test --boots` run on AArch64, at
`faa94e08`, passed 50 boots and failed 3: `normal-nopool`, `graphical-nopool`
and `login-persist`. (Its log, kept outside the tree, is named as if the run
were x86; it was AArch64.) A host investigation found one cause for each.

1. **`normal-nopool`: a stale failing line.** The boot reached everything its
   script asks for (`kurafsd`'s no-pool line, `init`'s rescue for Blank in
   place, the rescue `kurafsd`, `boot: rescue for Blank, access NoPool`,
   `rescued`'s banner) and failed at 2.349 s on `console1 attached 1`.
   `NORMAL_NOPOOL_FAIL_ON` still listed it from before 6J-6 and 6J-7, which
   made the recovery console attach console 1 by design.
2. **`graphical-nopool`: a script shared with the wrong image.** The
   graphical image is `Ramdisk::Graphical`, and only `Ramdisk::Normal`
   carries `etc/rescue.conf` (`each_ramdisk_has_its_config_files`), so its
   `init` has no recovery stage and takes the start the test images take:
   `init no system on Kura (IO); nothing more to start`, then `dispd no
   system, leaving boot log visible`. 6J-5 (`ac53e777`) rewrote the shared
   `NORMAL_NOPOOL_BOOT` to expect `boot: rescue (Blank)`, so this boot
   timed out waiting for a rescue that image cannot start.
3. **`login-persist`: a product bug.** An approved `kura clean` answered
   `BUSY` (`kc.out: kura clean "old" failed BUSY`, right after privd granted
   it). The cause is inferred, not seen: `kurafsd` logs no scrub start, and
   nothing was re-run. `Fs::prepare` binds every approval to the last commit and
   `consume_with` refuses `BUSY` once the pool has moved, so a background
   publication while the box was up (the first scrub is one such) breaks it; Stage 6 added
   background publishers (the 6H scrub, due at mount on a pool with no scrub
   record; 6E repair; 6F/6G conversion; 6I-8 health events), and the K-I2
   hold paused them only for maintenance approvals
   (`Approval::holds_maintenance`). A clean, purge, quota, volume or snapshot
   approval, and an approved read, had no protection, and `kura` does not
   ask again after a password box. The plan (6I-5) and K-I2 said "the CLI
   retries"; it never did after a box.

**Fixes.** Host only; no guest run.

- `normal-nopool`: `("console1", "attached 1")` leaves
  `NORMAL_NOPOOL_FAIL_ON`, and the script waits for it instead
  (`RECOVERY_CONSOLE_ATTACHED`, an `Await`: console 1 starts with the rescue
  stage, before `init` asks the rescue storage, so it may come before
  `init`'s report line; user/init/src/boot.rs). It also waits for `rescued`
  told the cause and access (`RESCUED_TOLD`, `rescued  rescue for Blank,
  access NoPool`, an `Await` too), and `rescued`'s line when the hand-off told
  it nothing (`rescued  not told why (…)`, `RESCUED_NOT_TOLD`) fails it, as
  does console 1 attaching a second time (a `Forbid` after the wait). The
  second stage, the Shift lines, the desktop and its password box, a pool
  found, `kurafsd` stopping and every normal-boot failure but the no-pool and
  rescue lines still fail it.
- `graphical-nopool`: its own script, `GRAPHICAL_NOPOOL_BOOT`, the pre-6J-5
  one with the `dispd` wait it had then: `kurafsd`'s no-pool line, `init`'s
  "no system on Kura (IO); nothing more to start" within 10 s, the log
  screen, `dispd`'s "no system, leaving boot log visible", then the 5 s quiet
  window. Its list, `graphical_nopool_fail_on`, keeps `init`'s `boot: rescue
  (` failing (from `NORMAL_BOOT_FAIL_ON`) and adds console 1 attaching
  (`GRAPHICAL_NOPOOL_FAIL_ON`) to the shared no-pool list.
  `no_pool_boot_check` takes both from `no_pool_script`, chosen by the
  command line (`GRAPHICAL_CMDLINE`). B14 no longer counts
  `graphical-nopool` as tested, and says what each no-pool boot checks.
- `login-persist`: `Approval::holds_background` (renamed from
  `holds_maintenance`, and moved to management.rs) holds background
  publication for every unexpired approval, maintenance or not, since every
  approval binds its commit (choice H1). `kurafsd`'s hold
  (`maintenance::waiting::hold`, `cadence::hold`) asks it unchanged, so the
  existing budget, at most 120 s of hold in any 240 s, still bounds what the
  wider hold can starve. After a password box, a change outside maintenance
  that the server refuses `BUSY` now prints the line maintenance already
  had: "The pool changed after the approval, so nothing was changed. Run the
  command again." (`Failure::after_approval`), before the bare status; a
  volume removal, which stays `BUSY` while the volume has saved versions or a
  membership change in progress (`Pool::busy_volume`), says "Nothing was
  changed: the pool changed after the approval, or <volume> still has saved
  versions or a change in progress." instead. Before any box, every request
  outside maintenance is now asked again as maintenance is
  (`maintenance::ask_ordinary`: on `Unprepared(BUSY)`, after 250 ms, at most
  40 times, a change bound to a fresh revision from the volume list each
  time); a change's lost reply (`UNAVAILABLE`) is asked once more as before,
  which may show privd's box again. `NOTICE` decides whether a health
  acknowledgement is owed by the hold budget, as the loop does: `cadence::hold`
  copies `Maintenance`'s budget into `Kurafsd::hold_budget`, and
  `Waiting::would_hold` asks it as `set` would decide at that moment, so an
  approval prepared in the same drain counts and one made with the budget
  spent does not. K-I2's Hold text and 6I-5's above say what is true now.

Tests: xtask `each_no_pool_boot_passes_its_real_log_and_fails_on_a_forbidden_line`
(both scripts replayed over the real lines of that run, `Within` and `Pause`
left out: each passes its own tail, the normal one only once console 1 has
attached and the graphical one only with `dispd`'s line; each fails on a
second stage, the Shift lines, the desktop, its password box, a pool,
`kurafsd` stopping, a crash, a give-up or a start failure put in, and the
graphical one on a rescue or console 1 attaching; the normal script waits on
the graphical lines and the graphical script fails at the normal rescue line,
the two failures of the run), with `homes_are_on_kura_with_or_without_a_pool`
and `the_demos_run_in_the_services_boot` updated; serve
`tests::management::a_scrub_between_prepare_and_consume_breaks_a_clean_so_the_clean_holds_it`,
`tests::management::every_approval_binds_its_commit_and_holds_background_work`
(the administrator's report, clean, purge, quota, a volume's create, limit,
reserve and remove, a snapshot's save and drop, usage, info and the snapshot
and volume lists: each holds until its expiry and not from it, a scrub's start
before its consume answers `BUSY`, and with nothing published it is consumed),
`controls::every_unexpired_approval_holds_background_work` (was
`only_an_unexpired_maintenance_approval_holds_maintenance`, whose name no
longer held); `kurafsd` `maintenance::dispatch::tests::hold`
`a_waiting_clean_holds_the_first_scrub_and_then_applies` and
`a_clean_approved_with_the_budget_spent_is_broken_by_the_scrub` (the real
`Maintenance` scheduler on a pool with no scrub record); `kura`
`maintenance::end_tests::a_change_refused_after_its_box_says_to_run_it_again`.
The other hold tests keep their meaning (a pause or cancel is a maintenance
approval, which holds as before). 25 mutants, run in a `git checkout-index` copy with its own target
directories, all fail them (round 1's are below): the hold for maintenance approvals only, for
maintenance or `op.changes()` (leaving out the approved reads), through its
expiry, or never (4); the after-box line for any `BUSY`, for reads, for
maintenance, or never (4); console 1 failing the normal boot again, the
recovery-console step dropped or made unordered (`Seen`), the normal rescue
line left failing (4); each of the seven shared no-pool failing lines
dropped (7); the graphical boot allowing console 1 or a rescue, losing the
shared list, getting the normal script for its command line, losing the
`dispd` wait, or expecting the rescue again (6). The replay test alone
catches all of the script mutants but the unordered step, which the
script's pin in `homes_are_on_kura_with_or_without_a_pool` catches. Commands: `cargo test
--no-fail-fast -p xtask -p sumi-kurafs-serve -p sumi-kurafs` (only the known
failures, which fail at `5ebc8296` too: `sumi-kurafs`
`list_splits_shared_subtrees_and_sparse_rewrites`,
`service_wipes_do_not_cross_the_saved_volume_boundary`,
`commits_draw_below_the_margin` and `a_bad_volume_id_counter_is_named_by_the_check`;
serve `a_full_pool_answers_no_space_and_recovers`; xtask
`kura::tests::sync_retries_when_full`), `cargo test --manifest-path
user-std/Cargo.toml -p kurafsd -p tools`, the guest `cargo check` of `kurafsd`
and `tools`, clippy on xtask, `sumi-kurafs-serve`, `kurafsd` and `tools` with
all targets (the same warnings as at `5ebc8296`) and rustfmt (no new
difference). Not reached by host tests: `kurafsd`'s `cadence::hold` and the
loop that calls it, `NOTICE`'s handler, and `kura`'s guest wiring of
`ask_ordinary` and the after-box line; the guest `cargo check` compiles them.

Review round 1 (the spec review blocked round 0 on the docs) added: the
pre-box retry, `NOTICE` on the budget, the removal's wording, the `rescued`
checks and the unordered console step, `Op::Trim` in the per-operation test,
G1 widened to the three paths, and stale "maintenance hold" wording fixed.
Its tests: `kura` `an_ordinary_request_is_asked_again_only_before_any_box`
(two refusals then the change, a fresh revision each ask; 40 retries then
given up; a `BUSY` after a box, another refusal and access denied asked once;
a lost reply asked once more unchanged, a read's not; a read asked again with
no revision) and the removal's line in
`a_change_refused_after_its_box_says_to_run_it_again`; `kurafsd`
`a_notice_sees_a_hold_only_within_the_budget`; the replay test now also
waits for `rescued` told, fails on `rescued  not told why`, passes with
console 1 before `init`'s report line, and does not complete when the
graphical `init` line names another cause (`NOT_FOUND`) or another end, with
a check that `rescued`'s source logs both lines. The replay test's check
that the boot waits for console 1 now drops that one line from the whole
log: a log cut short proved nothing, since the script reports done only on
the line after its monitor command. 26 more mutants, in the same kind of
copy, all fail the tests: the pre-box retry never, after a box too, for any
refusal before a box, one try too many, with no pause, with no fresh
revision, binding reads; a lost reply asked again for reads or never (9);
`NOTICE`'s budget question without the budget, only the hold in force, or
never held (3); the removal given the generic line, a line for any `BUSY`,
no volume named, or "run the command again" (4); `rescued` told dropped,
made ordered, with the wrong access, `not told why` no longer failing or
under `init`'s tag; console 1 back to an ordered step or dropped (7); the
graphical `init` line cut to "no system on Kura (" or to "(IO)" with no end
(2, round 0's survivor M13); the hold leaving out a trim (1). The replay
test alone catches all of the script mutants but `rescued` told made
ordered, which the real log cannot tell apart and the script's pin catches.
Not reached by host tests: `cadence::hold`'s copy of the budget and
`NOTICE`'s handler in conn.rs (`Waiting::would_hold` is tested), and `kura`'s
guest wiring of `ask_ordinary`.

Review round 2 (all three reviews found the same point) fixed the caller's
own connection. `kura` asks it before privd, and it is the only route for an
owner's own `kura snap save` or `drop`; the server refuses those `BUSY` at
once on a moved revision or a dirty pool, and round 1 turned that into a
`Failed(BUSY)`: no retry, and the after-box line though no box was shown.
Now `maintenance::ask_own_then_approved` holds the route and makes a `BUSY`
there `Unprepared`, so it is asked again with a fresh revision like any
refusal before a box; a revision that could not be read is `Unprepared` too
(asked again on `BUSY`, never sent stale). Once the retries run out,
`Failure::ordinary_line` prints the line maintenance gives ("The pool kept
changing or another request was waiting, so nothing was asked or changed.
Try again."), for a refusal that lasts (a purge's barrier, a clean during a
membership change, privd's or `dispd`'s limits) as much as for a busy pool.
The normal no-pool boot fails on console 1 attaching twice. Docs: 6I-8's
health turn, K-I2's hold, B14's quiet window, K-R3 and `init`'s item 6 (the
graphical image has no rescue stage either). Tests: `kura`
`a_busy_on_the_own_connection_is_asked_again_with_no_box` (the route: `BUSY`
is `Unprepared` and asks privd nothing, access denied asks privd, other
statuses are `Failed`, privd's answer passes as it came; an owner's own save
refused twice then saved with a fresh revision each time and no box; the
line after the retries), `an_ordinary_request_given_up_says_why`, and a
revision read refused or lost in `an_ordinary_request_is_asked_again_only_before_any_box`;
the after-box test's save and drop rows are now a volume not the caller's own
(privd approves those; an owner's own never ends `Failed(BUSY)`); `kurafsd`
`a_notice_after_the_approval_was_consumed_sees_no_hold` (an approval
consumed since the loop's last call holds nothing for `NOTICE`); the replay
test fails to complete when `rescued` is told another cause and access
(`rescue for Damaged, access Stopped`), and fails on a second console 1
attach, also after an early first one. 11 more mutants, all failing the
tests: the own connection's `BUSY` left `Failed`, every refusal there made
`Unprepared`, or its `BUSY` sent to privd; a failed revision read made
`Failed`, or a lost one sent anyway (5); the line before any box never, for
any refusal, or for maintenance too (3); `NOTICE` keeping a hold whose
approval was consumed (1); `rescued` told cut to "rescue for " (1); a second
console 1 attach allowed (1). Not reached by host tests: `kura`'s guest
wiring of `ask_own_then_approved` and `ordinary_line`.

Gaps. **None of the three boots has been re-run**, on either architecture,
and **the x86 boot suite has not run at all** at `faa94e08` or since; the
whole suite is owed on both. The no-pool scripts are replayed only over
AArch64 lines. The hold covers the password box only: `kura` binds a change
to the revision a `Volumes` request read just before privd prepares it; a
background commit in that moment, or before the caller's own connection
answers, is asked again since rounds 1 and 2, so only a revision that keeps
moving for about ten seconds, or a refusal that lasts, still ends a request
`BUSY` before any box, with the line above after about ten seconds; privd
logs a "Kura plan rejected" line for each of the up to 41 asks (K-I2 open
gap). `kurafsd`'s no-pool line on the graphical image still names a rescue
console that image lacks (choice 3). Follow-ups, out of 6G-R's scope: one
owner for the hold budget (`Waiting` lives in `Maintenance`, and `NOTICE`
asks a copy `cadence::hold` refreshes, so the two can differ for the instant
between the loop's second `hold` and a `NOTICE` in the next drain), and a
`busy_volume` check in `prepare` for a volume removal, so a removal that
cannot succeed is refused before its box rather than after.

### Rulings the owner has not yet seen (6G-R)

The owner has not answered G1 or H1; the defaults below were used under the
owner's standing instruction, "use the defaults for anything not answered".
Each is in the code, the tests or the open gaps, and each can change:

1. **G1: the graphical image carries no recovery stage.** Without
   `etc/rescue.conf` its `init` runs no boot decision at all
   (user/init/src/main.rs, item 6), so three paths have no recovery there: a
   graphical install with no pool or a broken system shows the boot log and
   never reaches the recovery console; holding Shift does nothing (`dispd`
   runs its detection window, but nobody asks); and an account service given
   up (a missing record included) has no fallback. That falls short of the
   recovery spec's "a missing block binding, failed storage service or
   unusable second-stage configuration must reach recovery" and of its Shift
   entry tested on both architectures, for graphical installs. Recorded as a
   gap (invariants, Open gaps, B14); the owner was asked (G1) and told all
   three paths. 6G-R only makes the boot check say what that image
   does; adding a recovery stage to the graphical image is a design change
   (its boot module, `init`'s hand-off from the desktop, the console over the
   splash) that no step has planned.
2. **H1: every approval that binds a revision holds background publication
   under the K-I2 budget** (owner asked, H1; default chosen). Every approval
   `Fs::prepare` gives binds one (`consume_with` answers `BUSY` once the pool
   has moved), so `holds_background` needs no per-operation rule. That
   includes the approved reads (usage, a snapshot's information, the
   snapshot and volume lists), which a rule of "maintenance or `op.changes()`"
   would leave out though they break the same way. The budget, unchanged,
   bounds how long background work can wait: any approval a process may ask
   privd for now spends it, as only `kura.maintenance` ones did. That
   includes the health turns, and with them the immediate damage alerts of
   2026-12-19: they can now wait up to 120 s behind any administrator's
   approval box (within the budget), not only a maintenance one; an
   acknowledgement made meanwhile is owed (`NOTICE`, on the same budget).
3. **`kurafsd`'s no-pool line is unchanged** ("nothing to log in to until
   the rescue console", also on the graphical image): `kurafsd` does not know
   whether a rescue stage exists, and the cheap way to learn it, a read of
   `/boot/etc/rescue.conf` on the start path, would be guest-only code that
   no host test reaches and no guest run has checked. Recorded with G1's gap.
4. **The after-box line is for changes outside maintenance only:** a `BUSY`
   before any box, from privd or the caller's own connection, is asked again
   and, once the retries run out, gets maintenance's line instead ("nothing
   was asked or changed"); an approved read's `BUSY` after its box and every
   other status keep the bare status, as before; maintenance already printed
   its own lines (`maintain`).
   An approved read gets none because it changed nothing and promises
   nothing: "nothing was changed" would be true but beside the point, and its
   bare `BUSY` already says to ask again. A volume removal gets its own line,
   since its `BUSY` can last (saved versions, a membership change).
5. **The normal no-pool boot waits for console 1 attaching and `rescued`
   told at any time before the quiet window** (`Await`), not as ordered steps
   after `init`'s report: console 1 starts with the rescue stage, before
   `init` asks the rescue storage (user/init/src/boot.rs), so it may come
   first; `rescued` logs its line only after the hand-off, but the two run
   side by side. A normal console before the decision would come with a
   second stage, whose own failing line catches it.

### 6M-3a · The fresh-install state and its completion evidence (2026-12-20)

Recovery spec "First boot" and the paragraph after the table ("Use a
separately validated fresh-install state. Publish the protected account
record and completion evidence durably before enabling login"), "Selections
across rewind" ("A pre-provisioning root must not re-enable administrator
creation"); invariants K-L1 (amended, "Fresh"), K-L3 (a new reason) and K-R6
(amended). The first half of 6M-3, "provision the first administrator at the
console"; its design note was approved by the coordinator with every choice
at its default. 6M-3b builds `accountd`'s setup mode, `logind`'s dialogue,
the configuration rule, the boots and the rest of the documents on top.

**The record.** Flag bit 2 of byte 11 of the installation record marks a
fresh installation (`InstallRecord::fresh`, `FRESH`). Only
`Pool::format_fresh_install` sets it (`InstallRecord::initial_fresh`;
`format` and `format_fresh_install` share `format_with`; without the
`stage6` feature it is `Invalid`, as there is no record to carry it).
`mark_provisioned` clears it in the change that records the boundary, so the
completion evidence and the end of the fresh state are one record change
(K-L1's write order: a cut leaves one or the other). `validate` refuses
fresh beside a boundary, `decode` refuses it and every unknown bit, and a
copy written before 6M-3 (bit 2 clear) reads as not fresh; no version or
feature bit changes. Nothing else sets the flag, and a rewind never touches
the record, so no rewind makes an installation fresh again.

**Rewind.** While the flag is set, `open_inner` refuses a writable open of
any root but the newest with `OpenError::Ineligible`, after the boundary
check and before reading a tree, and `rewind_targets`/`preview_rewind` give
every other root the reason `RewindIneligible::AwaitingFirstAdministrator`
(from the record in `judge`'s damaged-root branch, from
`RewindRefusal::awaiting_first_administrator` in its readable branch, so
the preview and the writable open agree). A first administrator saved before
its provisioning was marked could otherwise be rewound away, and creation
offered a second time. `Pool::awaiting_first_administrator` reports the flag.

**The service.** `Fs::install_state` answers the record as `Fresh`,
`Unprovisioned` (flag clear, no boundary: every seeded pool from before
6M-3a, and a pool whose first start has not marked it yet) or
`Provisioned`, and whether the pool is writable (open read-write and not
failed). `Fs::provision(now)` on a pool already provisioned answers that it
was marked before and writes nothing, also on a read-only pool; otherwise it
calls `mark_provisioned`, and when that is `Busy` (work since the last
commit: the account record `accountd` just saved, its copies, a home) it
commits that work, so the boundary covers it, and marks. `kurafsd` serves
one request at a time, so nothing lands between the commit and the mark. A
read-only pool gets `ACCESS_DENIED` and a failed pool `IO` (the pool's own
refusals); a failed commit, or a failed record change, is `IO` too. An `IO`
is no answer: the change's first copy may have been written before a later
write or flush failed, so the mark may be durable, and `accountd` learns it
only by asking `INSTALL_STATE` again after its restart (6M-3b). It answers the boundary when this call made the mark.
`kurafsd` answers the new `homes` requests `INSTALL_STATE` (0x1003, reply
`InstallState`: installation byte 1–3 and a writable byte) and `PROVISION`
(0x1004, bare status) only on `accountd`'s storage connection at its volume
root, as `REMOVE_HOME` and `RECONCILE` are
(`user-std/kurafsd/src/install.rs`): on any other tree connection, or below
that root, they are `ACCESS_DENIED`; on a control handle they get its
`denied()`, `ACCESS_DENIED`, which spends an approval as any refused control
request does; on a homes or storage connection, or a node handle, they get
`UNSUPPORTED`; a request with handles, a body, a zero
transaction id, flags or a status is `BAD_MESSAGE` before anything is
written. The `PROVISION` that makes the mark logs `installation
provisioned at commit <n>`, once; a repeated one logs nothing. Nothing on
Sumi asks yet.

**xtask.** `make_image` is now `make_image_as(.., Provision::Seed(seed))`:
after naming `sys` the default system it marks provisioning complete, at the
commit that holds the accounts (6M-2 choice 14's promise; record generation
3). `Provision::FirstBoot { console_conf }` formats with
`format_fresh_install`, writes only `etc/console.conf` (no account file, no
`service/accountd`; `kurafsd` makes the storage volume when `accountd`
first opens it) and marks nothing; `write_seed` writes its `console.conf`
the same way (`write_console_conf`, `write_files`). An existing Kura disk is
never kept as a first-boot disk: without `--fresh` it is refused, untouched.
`cargo xtask kura-image --first-boot` makes such a disk from the normal
ramdisk's `console.conf` (`image::normal_console_conf`, which `normal_seed`
now uses too) and reads no account file; its line, the usage and the docs
said that until 6M-3b the disk is expected to boot to the recovery console
for missing accounts (not booted; 6M-3b-1 replaced that wording). Without
the flag `kura-image` is unchanged (Q1).

Tests: sumi-kurafs `format::install::tests::the_fresh_flag_is_bit_2_and_never_beside_provisioning`
(pinned flag byte at both copies, fresh beside provisioned refused by
`encode` and `decode`, bit 3 refused, a pre-6M-3 copy not fresh) and the
two new flag bytes in `every_malformed_copy_is_refused`;
`pool::install::tests::format_fresh_install_sets_only_the_flag`,
`mark_provisioned_clears_fresh_in_one_change`,
`a_cut_while_marking_a_fresh_pool_leaves_fresh_or_provisioned` (a cut
after each write, a failed first flush, and the first copy durable with the
second unflushed or torn),
`nothing_sets_fresh_again`, `a_fresh_pool_refuses_every_writable_rewind`;
`tests::pool::a_fresh_install_needs_the_installation_record` (legacy
fixtures); `pool::rewind::tests::a_fresh_installation_is_never_a_rewind_target`;
sumi-kurafs-serve `tests::install::each_record_state_is_answered`,
`provision_commits_the_record_then_ends_the_fresh_state`,
`a_read_only_pool_is_not_provisioned`,
`a_read_only_pool_already_provisioned_answers_ok`,
`a_failed_pool_is_not_writable_and_is_not_provisioned`; kurafsd
`install::tests::only_accountd_s_storage_root_is_answered`,
`a_malformed_request_is_refused_before_anything_is_written`; sumi-proto
`tests::install_state_round_trips`; xtask
`kura::tests::make_image_writes_a_clean_pool_with_the_system_volumes`
(now generation 3, a boundary at the commit holding the account record,
never fresh), `a_first_boot_disk_is_fresh_and_holds_no_account`,
`a_first_boot_disk_replaces_a_kura_disk_only_when_fresh`,
`image::tests::kura_image_first_boot_reads_no_account_file` (a fixture root
whose account file does not parse, never the checkout's `conf/`; the
seeded form's refusal names the file, and a second `--first-boot` needs
`--fresh`).

Gaps: the `conn.rs` arm runs only on Sumi (the guest `cargo check` builds
it; its decision is `install::answer`, host-tested). No guest boot: the
first-boot and cut boots come with 6M-3b. A first-boot disk was expected to
boot to the recovery console for missing accounts (`accountd` exits 6,
K-R6; not booted) until 6M-3b's setup mode reads the flag. The recovery stage writes nothing for any
of 6M-3 (it does not depend on the rescue write window).

### Rulings the owner has not yet seen (6M-3a)

Made while designing 6M-3. The coordinator approved the design note with
every choice at its default and sent Q1 and Q2 to the owner; the owner has
not answered, and none of these has the owner's approval. The choices of
the note that 6M-3a builds:

1. **The fresh flag sits in the installation record** (bit 2), set only by
   a format and cleared only by `mark_provisioned`: outside every tree and
   bound to the installation; a marker in a tree could come back with a
   rewind.
2. **No version or feature-bit bump.** Old pools read as not fresh, and a
   build from before 6M-3 refuses a fresh record as damage, failing closed.
   Pools are recreated at the Stage 6 merge (6L-1). The alternative is
   record version 2.
3. **The completion evidence is the record's `provisioned` boundary,** not
   a separate file: it exists, is durable in two copies and cannot be
   rewound. 6M-3b sets it only after the account record is durable, read
   back and its public copies published.
5. **`kurafsd` answers `INSTALL_STATE` and `PROVISION` only on
   `accountd`'s storage connection,** as new `homes` ordinals: that
   connection already carries `accountd`'s authority (N10), so no new grant
   or node exists.
9. **A fresh pool refuses every writable rewind until provisioned,** with
   the reason `AwaitingFirstAdministrator`: it closes the "a rewind
   un-saves the administrator" path before 6L-5 builds rewind execution.
   Rejected: refusing only below the boundary, as for a provisioned pool; a
   fresh pool has no boundary, so every root would stay a target.
10. **xtask keeps seeding test and development pools, now marked
    provisioned; `kura-image` stays seeded until Q1 is answered,** with
    `--first-boot` optional: the owner's commands stay the same by default.
    This revisits 6M-2 choice 17: the run disk is still a development pool
    xtask provisions, now with completion evidence.
11. **A record with the flag clear and no boundary is reconciled by marking
    it provisioned** (`Unprovisioned`): marking only narrows what a rewind
    may do, and it upgrades pre-6M-3a disks in place. 6M-3a gives the means
    (`PROVISION` on such a pool marks it); `accountd` calling it at its
    first start is 6M-3b's. Rejected: leaving such pools unmarked (any root
    stays a rewind target, also one from before the accounts), or refusing
    them (every disk made before 6M-3a would stop booting).

Made while building 6M-3a, not in the note:

15. **`PROVISION` marks, and when the pool holds uncommitted work
    (`Busy`) commits it first and marks once more; on a pool already
    provisioned it answers OK and writes nothing:** the boundary must cover
    what `accountd` wrote, and the call must be safe to repeat after a lost
    reply (spec: "Reconcile ambiguous completion without rerunning
    administrator creation"). `kurafsd` serves one request at a time, so the
    second mark meets no new work. Review round 1 replaced an earlier form
    (a `SYNC` first, then a retry after `Busy`), whose two steps each hid
    the other from the tests. Rejected: no commit (the boundary would miss
    the record `accountd` just saved, and every call would answer `BUSY`),
    or failing a repeated call as `EXISTS` (a retry after a lost reply would
    look like a failure).
16. **`INSTALL_STATE` also tells whether the pool is writable,** so 6M-3b's
    `accountd` can tell a fresh pool it cannot provision (choice 12, exit 6)
    without trying a write. Rejected: a trial write (it would write on a
    pool that is to be left alone, and a failed one could fail the pool).
17. **`format_fresh_install` is `Invalid` without the `stage6` feature:**
    no record exists to carry the flag, and a pool claiming to be fresh
    without one would fall back to "no record means first boot".
18. **A first-boot disk has no `service/accountd` volume at all:** `kurafsd`
    makes it when `accountd` first opens its storage, as for any service.
    Rejected: an empty `service/accountd` made in advance (one more thing a
    first-boot disk must hold, and an empty storage is what a lost database
    looks like).
19. **`kura-image --first-boot` refuses an existing Kura disk without
    `--fresh`** (review round 1): keeping it would print "kept" over a disk
    that is seeded and provisioned, not a first-boot disk.

Choices 4, 6–8, 12–14 (where provisioning runs, text consoles only, the
rescue menu, the password rule, a fresh read-only pool, the first
administrator's shape, the setup node) belong to 6M-3b.

**Owner questions still open (asked through the coordinator; defaults in
force until answered):**

- **Q1.** Should `kura-image` make a first-boot disk by default (6M-2
  choice 17's promise), keeping seeding only for automated or disposable
  disks? Default until answered: no; `--first-boot` is optional.
- **Q2.** Should the first administrator's password have a minimum length
  (and then `passwd` too)? Default until answered: no new rule (6M-3b).

### 6M-3b-1 · `accountd`'s setup mode and the completion step (2026-12-20)

Recovery spec "First boot" ("Verify durable completion before enabling
login"; "Reconcile ambiguous completion without rerunning administrator
creation"; "Never … treat a missing existing database as first boot");
invariants A1, A2, K-R3, K-R6 (amended), K-L1 (amended) and the new K-R7.
6M-3b was split in two for size: this half builds `accountd`'s side, the
completion step in `kurafsd`, the protocol, the shared account base and the
configuration rule; 6M-3b-2 builds `logind`'s dialogue, the graphical
pointer, the two boots and the rest of the documents. Until then a first-boot
disk is expected to sit in the setup mode with nothing to ask for the
administrator: nobody can log in (no guest has booted one).

**The start** (`user-std/accountd/src/setup.rs`, host-tested; `program.rs`
`begin`). `accountd` reads its storage's record after the start's recovery
(`store::start`), asks `INSTALL_STATE` on its storage connection (exit 5 if
it cannot), and decides by `setup::start`:

| record | installation | start |
|---|---|---|
| yes | provisioned | serve |
| yes | fresh or unprovisioned, writable | `RECONCILE`, the public copies, `PROVISION`, serve (`provisioning completed from the saved record`; a failure exits 5) |
| yes | fresh, read-only | exit 6, `fresh installation on a read-only pool: its first administrator's provisioning is not complete` (ruling 21) |
| yes | unprovisioned, read-only | serve, unmarked (ruling 21) |
| no | fresh, writable | the setup mode |
| no | fresh, read-only | exit 6, `fresh installation on a read-only pool: cannot create the first administrator` |
| no | unprovisioned or provisioned | exit 6, `no account record …: not a first boot` (6M-2, unchanged) |

So a lost record on an established pool is still never a first boot, login
on a fresh installation never comes before its mark, and a record that is
there is never created again: a start that finds it on a pool not yet
marked only completes the mark (choice 10; 6M-3a choice 11 for
pools from before 6M-3a, which every seeded run disk is).

**The setup mode.** No accounts, no public copies, `VERIFY` and every admin
request `UNAVAILABLE` (`Setup::login`), so nobody logs in and no account
changes. A new node `setup` (`setup:/admin/accounts/setup`, a `NODE` open
from its supervisor only, then an open of `""` on it) carries the new
`sumi_proto::accounts` requests: `SETUP_STATE` (0xB30) answers `SetupReply`
(`Needed`, `Creating`, `Established`) in every mode, and
`CREATE_FIRST_ADMIN` (0xB31: name, full name, password; `Debug` hides the
password) is taken only in `Needed`: `BUSY` while one is being made,
`EXISTS` once made, `Invalid` for a name `Accounts::check_first_admin`
refuses (not a valid account name, or `root`'s, `admin`'s or a group's), a
full name the record cannot hold, or a password `new_password_ok` refuses
(choice 8). A taken request moves the mode to `Creating` and goes to the
Argon2 worker unrated, as `SET_PASSWORD` does (one at a time; a request
dropped before it runs, or one that cannot be handed to the worker, no salt
or the worker gone, moves the mode back). Then `Setup::create`, in
`setup.rs` over the program's steps (the trait `setup::Creation`, so the
order and every failure point are host-tested):

1. the record: `Accounts::first_admin` (the new `Accounts::base()`, root
   with no password and the groups root and admin, which xtask's
   `accounts::files` now starts from too; the administrator by `add_user`'s
   pick, uid and gid 1000, home `/home/<name>`, shell `/bin/fude`, listed in
   `admin`; choice 13);
2. saved by C4's sequence with its copies (`changed`; a copy that cannot be
   written is only logged): a failure before the marker leaves no record
   and the mode back at `Needed`; at or after it,
   `accountd` exits 5 and its restart serves whichever record the storage
   holds;
3. read back (`store::start`) and compared with the record saved: else exit
   5;
4. `PROVISION`, waited for up to 30 s: any error exits 5, and the restart
   finds the record and completes the mark; `IO` is no answer (6M-3a), so
   `accountd` never decides from it;
5. only then `Established`, the request answered `OK`, and
   `first administrator <name> created` logged (no password, no hash).

**The completion step** (`Fs::complete_provisioning`, which `PROVISION`
now calls with `kurafsd`'s home skeleton). A pool already provisioned
answers `OK` and writes nothing. Otherwise a failed pool is `IO` and a
read-only one `ACCESS_DENIED` before anything is read; a storage with no
account record is `NOT_FOUND` and nothing is marked (the completion
evidence is only ever for a saved record); pending home removals are
resolved as by `RECONCILE`; every missing home of the record's users is made
as `kurafsd`'s start makes them (`homes_from`: the first administrator gets
`/home/<name>` now, not at the next boot; the design note had said
`RECONCILE` makes it, which it does not); then `provision` commits and
marks. So the boundary covers the saved record and what was written by
then: the public copies, which `accountd` writes before it asks (a copy it
cannot write is only logged, and written at its next start), and the homes
made. A home that cannot be made does not stop the mark, as at `kurafsd`'s
start: it is counted (`Completed::homes_missing`), `kurafsd` logs
`provisioning: N homes could not be made (made at the next start)`, and its
next start makes it. Rejected: failing the step on a copy or a home (a
first administrator who cannot log in over a missing `/etc/group` copy or
home, both of which every start redoes).

**Configuration.** The three system configurations publish
`setup:/admin/accounts/setup` from `accountd`, `logind`'s view keeps it,
and `privd`'s view keeps `/admin/accounts/verify` and
`/admin/accounts/admin` instead of `/admin/accounts` whole (which would hold
the setup node). `sumi-config` refuses any view but `logind`'s that keeps
the node, a path inside it, or a path above it (`SETUP_NODE`,
`SETUP_NODE_HOLDER`; choice 14), `logind`'s included for anything but the
node itself; any node but `accountd` that publishes the node, a path inside
it or above it, and `accountd` too for anything but the node itself
(`SETUP_NODE_PUBLISHER`, as `POWER_NODE` is `init`'s alone: whoever served
it would receive the password); and a view that keeps the node in a
configuration where `accountd` does not publish it.

**Review minors of 6M-3a folded in:** a failed pool answers `IO` (pinned in
`tests::install`), and `PROVISION`'s `IO` is documented as no answer, with
`an_io_answer_can_hide_a_durable_mark`; the control-handle wording; the
6L-2 default-system refusal named beside the fresh refusal
(`decide.rs`, `pool.rs`); an export destination whose installation record
is fresh is refused like a provisioned one (6K-4b's check); K-R5's dated
"before 6M"; the `--first-boot` lines say what is expected, not booted; the
`--first-boot` refusals in `make_image_as` name the first-boot command;
K-L1's Checked-by names the `--no-default-features` run; `write_files`
takes a `NewFile`.

Tests: accountd `setup::tests::the_start_follows_the_table` (both
read-only rows with a record), `a_creation_enables_login_only_after_every_step`
(no hash, a refused field, a save failing before or after its marker, a
read-back that differs, `PROVISION` not `OK`, a creation outside its turn),
`an_administrator_is_begun_once_and_only_when_needed`,
`the_setup_mode_s_empty_record_loads_to_no_accounts`; sumi-accounts
`tests::the_first_administrator_is_the_base_and_one_admin`; xtask
`accounts::tests::the_files_start_from_the_shared_base`; sumi-proto
`tests::setup_round_trips`; sumi-kurafs-serve
`tests::install::completion_makes_the_record_s_homes_then_marks` (with an
already marked read-only pool: nothing written),
`completion_resolves_pending_home_removals_first`,
`completion_refuses_a_removal_it_cannot_resolve`,
`a_home_that_cannot_be_made_is_counted_and_the_mark_made`,
`an_io_answer_can_hide_a_durable_mark`, the failed pool's `IO`; kurafsd
`install::tests::only_accountd_s_storage_root_is_answered` (no record:
`NOT_FOUND`; with one, the home made and covered); sumi-config
`only_logind_keeps_the_setup_node` (the publisher rule too),
`accountd_is_configured`,
`logind_is_configured`, `privd_is_configured`; sumi-kurafs-serve
`export::kura` (`media_system_disks_other_pools_and_the_source_stay_refused`,
the fresh destination).

Gaps: `accountd`'s `program.rs` runs only on Sumi (the guest `cargo check`
builds it; its decisions and the order of save, read-back, `PROVISION` and
login are `setup.rs`'s and `sumi_accounts`', host-tested, but the steps
themselves, the gating of `VERIFY` and the admin requests, and the mode
going back when a request cannot reach the worker are reached by no host
test). `PROVISION` is waited for 30 s (`PROVISION_MS`): the queued boots
must show that is enough under slow AArch64 QEMU (a timeout exits 5, and
the restart completes the mark). Nothing asks on the setup node until 6M-3b-2: until then a
`--first-boot` disk is expected to sit in the setup mode with nothing to ask
for the administrator, so nobody can log in on it (not booted). A `PROVISION`
that can never succeed ends, after `init` gives up on `accountd`, in the
recovery console for missing accounts, whose text says the records cannot be
read (G2 of the note). Until the first administrator exists, the
administrator-only alert details have no audience (K-I4). No guest boot.

### Rulings the owner has not yet seen (6M-3b-1)

Made while designing 6M-3 (coordinator: every choice at its default; not the
owner's approval). The choices 6M-3b-1 builds:

4. **Provisioning runs in the normal second stage, with `accountd` in a
   setup mode** (and `logind` asking, 6M-3b-2): no rescue write, and no
   second writer of the record. Rejected: the recovery console (it serves
   no service volume, K-R4, and its `kurafsd` writes nothing, K-R2), and a
   separate first-boot stage started by `init` (a third stage configuration
   and routing for the same writer).
8. **The password rule is `new_password_ok`, no new minimum,** as for
   `passwd` and xtask (Q2 open).
12. **A fresh installation on a read-only pool exits 6** (the recovery
    console for missing accounts follows): creation would fail at the save.
    Rejected: the setup mode on a pool that cannot save.
13. **The first administrator: uid and gid by `add_user`'s pick (1000 on
    the base), home `/home/<name>`, shell `/bin/fude`, groups its own and
    `admin`;** the base is `Accounts::base()`, shared with xtask. Rejected:
    a shell or uid asked for (more to validate for no need).
14. **Only `logind`'s view keeps `/admin/accounts/setup`,** a `sumi-config`
    rule in all three system configurations: the node is the authority
    (N10), and no remote login service may get it. `privd` loses its
    whole-directory keep of `/admin/accounts` for that. Rejected: gating
    the requests on a uid or a console (no root gates; N10).

Made while building 6M-3b-1, not in the note:

20. **`PROVISION` makes the record's missing homes before it marks, and
    refuses a storage with no record (`NOT_FOUND`).** The note's step 5 said
    `RECONCILE` makes the home; it does not (homes are made at `kurafsd`'s
    start), so a first administrator would have had no home until the next
    boot. Making them in the same request puts them under the boundary, and
    the refusal means no pool is ever marked provisioned without an account
    record. It widens what `accountd`'s storage connection can do: until
    the mark, it can now have homes made, though only the saved record's
    missing ones, as `kurafsd`'s start makes (invariant N10 had named homes
    made only through `/admin/homes`, `privd`'s). Rejected: a new home
    request from `accountd` (a new authority and another `kurafsd`
    request), or no home until the next boot.
21. **A record on a read-only pool not marked provisioned: served,
    unmarked, on a pool from before 6M-3a; exit 6 on a fresh
    installation.** A fresh pool with a record and no mark is a cut between
    the first administrator's save and its mark; the recovery spec wants
    durable completion verified before login is enabled, and a read-only
    boot cannot write it, so `accountd` exits 6 and the recovery console
    for missing accounts follows (a writable boot completes it). A pool
    from before 6M-3a (not fresh, no boundary; its accounts xtask wrote) is
    an established installation whose read-only boot is by choice: it boots
    normally (6J–6M Q5) and is marked at its next writable start. Rejected:
    serving both unmarked (login on a fresh installation without its
    completion evidence, review of 6M-3b-1 round 1).
22. **`CREATE_FIRST_ADMIN` runs on the worker unrated** (no rate limit,
    like `SET_PASSWORD`): it checks no password, and only one is taken at a
    time. Rejected: the per-name limiter (it limits guesses, and there is
    nothing to guess).
23. **In the setup mode, `VERIFY` and admin requests answer `UNAVAILABLE`,
    lookups answer from no accounts, and no copies are written:** no
    Argon2 run is spent on a login that cannot succeed, and `/etc` keeps no
    account file until there is a record. Rejected: serving the base's
    root (it has no password, so nothing gains, and lookups would show an
    installation that does not exist yet).

**Owner questions still open:** Q1 and Q2 (6M-3a), defaults in force.

### 6M-3b-2 · The console dialogue, the graphical pointer and the boots (2026-12-20)

Recovery spec "First boot" (the console provisioning itself); invariants
K-R7 (amended), A1, D8, K-R3's note, K-R6, K-L1's gaps. The second half of
6M-3b: what asks on the setup node.

**The dialogue** (`user-std/logind/src/setup.rs`, a state machine with no
system calls, host-tested; routed by `console.rs`'s `act_setup`). Every
text console runs it before the login dialogue, on the same job: it marks
the screen `login` and its user nobody (D8: it takes a password) and asks
`SETUP_STATE`. `Established` hands the console to the login dialogue.
`Needed` prints

    Sumi is newly installed. Create its first administrator.
    This account can approve system changes (group admin).
    Account name:

then `Full name (may be empty): `, `Password: ` and `Password again: `
(echo off), and the confirmation (`Create administrator "<name>" (<full
name>)? Type yes to create: `). Each field is checked as typed with the
rules `accountd` applies again (`Accounts::check_first_admin`,
`new_password_ok`): a refusal says why and asks the same question; two
passwords that differ ask the password again; anything but `yes` prints
`Not created.` and starts again at the name. `yes` sends
`CREATE_FIRST_ADMIN` from a cleared buffer and prints `Creating the
administrator...`; the answer comes after the save, the read-back and the
mark. `OK`: `Administrator <name> created. Log in with it now.`, `first administrator
created on console N` logged, and the login prompt. `EXISTS`: made on
another console, the login prompt. `BUSY` or `Creating`: another console is
making it; a wait (`DELAY_NS`) and the state asked again. `Invalid`: why,
and the name again. No answer or another status: the status logged (never a
field), a wait, and the state asked again, so a restarted `accountd`
decides whether the record was saved. Ctrl+C at a question clears the
screen and starts again; the password idle (`PASSWORD_IDLE_NS`) runs from
the password prompt to the confirmation and drops everything typed. Waits
are numbered from `WAIT_BASE`, apart from the login dialogue's.

**`logind`'s program** (`main.rs`). A third client, the setup node
(`KEY_SETUP`); `Known` (`Unknown`, `Needed`, `Established`) is kept for the
boot: once any console learns `Established` (or `EXISTS`, or its own
creation), a console started later goes straight to the login dialogue.
An open refused `NOT_FOUND` (a view without the node) counts as
`Established`.

**The graphical pointer.** The login wire gets `Kind::Setup` (the last
kind, serial 0 like `Ready`; every older kind keeps its byte). `logind`
connects the greeter only once the state is known (it asks on its own if no
ask is out) and sends `Setup` instead of `Ready` while the administrator is
wanted; once `Established` is learned it sends `Ready`. `dispd`'s greeter
has a new `Phase::Setup` (from `Offline` on `Setup`, to `Entry` on
`Ready`): the form reads "New installation:" and "This new installation
needs / its first administrator. / Use console 1: Ctrl+Alt+F1" and takes no
input. `Setup` counts as the login service ready for `dispd`'s start
deadline.

**The boots** (written and queued, not run). `kura::first_boot_disk` makes
a test boot's disk a fresh installation (`Provision::FirstBoot`), and with a
record also writes it as `accountd`'s record with its copies, committed and
unmarked (`write_record`, factored out of `write_seed`); it refuses any disk
outside the test boots' folders before touching it (`test_boot_disk`, now
shared with `remove_account_record`). Then `sync_sys` and `assemble`.
`normal-firstboot`: `accountd`'s setup-mode line, console 1 in front,
`carol`, `Carol Example`, the test password twice (`Step::Secret`), `yes`;
`kurafsd`'s `installation provisioned at commit`, `first administrator
carol created`, `logind`'s `first administrator created on console 1`, and
`carol logged in on 1 (session 1)`, with any login forbidden before the
created line; then the same disk again (`2 users, 3 groups (from
storage)`, a login, no setup at all). `normal-firstboot-cut`: a first-boot
disk holding `carol`'s record (`accounts::first_admin_files`, the same
record `Accounts::first_admin` makes), unmarked: `provisioning completed
from the saved record`, the mark, a login, and nothing created. All three
fail on the password in any line, a crash, a give-up, rescue, `no account
record` or a failed creation or mark.

**Review minors of 6M-3b-1 round 2 folded in:** the AccountsMissing text
(K-R3's note); 6M-3 choice 7 listed below; the publisher and bind rule
(ruling 24); `check_setup_publish` and `check_power_publish` refuse bind
scopes; `session_keep_lacks_the_setup_node`; the spec's 6M-3b-1 status names
ruling 21's exception; `store::read_back` (ruling 31); the note on
`impl setup::Creation` (the steps never touch `self.setup`: `Setup` is
`Copy`, and the caller's copy is what `create` changes); long lines
wrapped in `accountd`'s `main.rs` and `services-system.conf`; a plain
comment in xtask's `accounts.rs`; `completion_refuses_before_it_reads` (a
read-only fresh pool with no storage record is `ACCESS_DENIED`, not
`NOT_FOUND`; a failed one is `IO`) and `completion_removes_before_it_makes_homes`;
ruling 32.

Tests: logind `setup::tests` (`the_start_asks_the_state`,
`another_console_or_no_answer_waits_and_asks_again`,
`the_questions_come_in_order`, `refused_answers_ask_again`,
`only_yes_creates`, `the_answer_decides_what_follows`,
`ctrl_c_starts_again`, `idle_drops_the_password`,
`nothing_typed_is_logged`, `a_failed_timer_never_ends_a_pause`,
`made_elsewhere_hands_the_console_on`); sumi-accounts
`the_first_administrator_is_the_base_and_one_admin` (`rescue` refused);
dispd `setup_points_to_console_one_until_ready`,
`the_setup_lines_fit_the_form`; sumi-proto `setup_is_a_new_last_signal`;
sumi-config `only_logind_keeps_the_setup_node` (bind scopes),
the power bind scopes, `session_keep_lacks_the_setup_node`; sumi-rescue
`the_missing_accounts_text_fits_a_fresh_installation_too`; accountd
`store::tests::the_read_back_reads_and_recovers_nothing`; sumi-kurafs-serve
`completion_removes_before_it_makes_homes`, `completion_refuses_before_it_reads`;
xtask `a_first_boot_disk_is_made_only_on_a_test_boot_s_disk`,
`the_first_administrator_s_files_are_accountd_s_record`,
`the_first_boot_scripts_take_only_their_own_logs`.

Gaps: `logind`'s program (`act_setup`, the cached state, the greeter's
`Setup` and `Ready`) and `dispd`'s drawing run only on Sumi (guest `cargo
check`). A view without the setup node counts as `Established` (ruling 26):
were the open ever refused `NOT_FOUND` on a fresh installation (`accountd`
starts first and keeps the node in every mode, but a restart could open a
window), the consoles would show a login that cannot succeed until `logind`
restarts, which on a fresh installation means a reboot. The boots are
written, not run: the owner's test machine runs them (with the whole suite
owed on both architectures). They type the password straight after the full
name, as the login boots type it after the name; they scan only the log, so
they show the password is never logged, while whether it was ever echoed on
the screen before echo went off stays unchecked (by eye or a screenshot). Until the first administrator
exists the administrator-only alert details have no audience (K-I4). The
recovery menu still shows an established installation (choice 7). The
greeter's prompt connect once the state is known (`desktop_setup_known`)
and `dispd` taking `Setup` as the login service ready run only on Sumi.
The greeter and the console prompts wait for `accountd`'s `SETUP_STATE`
answer, which comes only after its start, `PROVISION` included (up to
30 s) on a first writable start of a pool from before 6M-3a or after a
cut, against `dispd`'s 30 s `LOGIN_WAIT_NS`: slow AArch64 QEMU may miss it.
The echo race is K-R7's and A1's gap too.

**Review round 1 of 6M-3b-2 (verifier, quality, spec), fixed:**
- *A hot loop when the timer fails* (quality I1). The login dialogue's delay
  is taken as over when its timer cannot be armed; the setup dialogue's
  pause would then ask at once, and an ask that fails at once would loop.
  The pause now has its own `WaitKind::Retry`, which a failed timer does
  not end (`ends_if_timer_fails` ends only `Delay`); a pause reads lines,
  and a typed line or Ctrl+C asks again (with a `Flush`).
  `a_failed_timer_never_ends_a_pause`.
- *The greeter one second late on every graphical boot* (verifier I1): the
  first `desktop_deadline` put the connect off a second while the state
  was unknown. `learned` now calls `desktop_setup_known`, which sets the
  retry to now when the state first becomes known and no greeter is
  connected. Sumi-only (a gap).
- *Power invariant O2* (spec I1): a dated amendment for the bind-scope
  rule.
- Minors: a console asking a question or waiting when another console
  makes the administrator is told (`setup_established_everywhere`, fed
  once when `logind` first learns `Established`): it drops what was typed,
  turns echo back on, prints `OTHER_CREATED` and goes to the login prompt;
  `BUSY` or `Creating` and then `Established` prints `OTHER_CREATED`, a
  wait for anything else `EXISTS_NOW` (`made_elsewhere_hands_the_console_on`);
  what was typed during a pause is flushed before the first question; the
  name `rescue` (the recovery console's account, `RESCUE_USER`) is refused
  by `check_first_admin` (note §3); `normal-firstboot` forbids a second
  created line from `accountd` or `logind` (note §6); the AccountsMissing
  text ("A new system sets up its administrator only when started
  writable.") and the rescue menu's provisioning reason ("A new
  installation makes its first administrator at a normal writable
  start.", which the rescue stage shows on a fresh installation booted
  read-only too, since it reads no fresh flag) are true for a saved but
  unmarked administrator and for a writable start whose `accountd` keeps
  exiting 5; the `AccountsMissing` and `FreshInstall` docs in sumi-rescue;
  misplaced doc comments in xtask; K-R7, A1, D7j and the spec's wording.

**Mutants for all of 6M-3** (the note's §10 list, closing 6M-3; a copy
with its own target directories): 82 run, 80 killed. 6M-3a's engine,
`kurafsd` and xtask set (the flag set by `format`, not cleared by
`mark_provisioned`, fresh beside provisioned accepted, an unknown flag bit,
the writable-rewind refusal, the rewind reason, `INSTALL_STATE`'s labels,
the account-root check, `PROVISION`'s commit and retry, the repeat mark,
the first-boot disk and the seeded marks) was run at 6M-3a and its
survivors re-run then; re-run now: 9 of 9 killed. 6M-3b-1's (start table,
setup modes, `Setup::create`'s order, completion, homes, configuration):
35 of 37 killed (two of them now only by a compile error, as the
completion step's API moved since; both were killed by tests at 6M-3b-1); 6M-3b-2's (dialogue, timer, made elsewhere, greeter,
read-back, refusal order, bind scopes, wire, `rescue`, boots): 36 of 36.
The two survivors are equivalent: `first_admin` without its own full-name
check (`add_user` refuses the same full names), and `complete_provisioning`
without its failed-pool check (every read of a failed pool answers `IO`
too, so the answer is the same). One 6M-3b-1 mutant no longer applies
(the table it changed is now two rows, each mutated). Owed (Sumi-only, no
host seam): `accountd`'s `program.rs` gating of `VERIFY` and admin requests,
`logind`'s routing and broadcast, `dispd`'s `Setup` as ready (D4), the
greeter's connect at once.

**Review round 2 of 6M-3b-2, fixed:** the first-boot scripts waited for
`dispd`'s `screen 1 mark login` and `front 1 matches its buffer`, which only
test images print (`test_log_frames`; spec I1). They now wait for lines the
normal image logs: `logind`'s new `first administrator asked for on console
1` (logged when a console's setup dialogue asks its first question; no typed
field) before switching to console 1 on the first boot, and console 1's
`session handed to /admin/login` on the other two, each followed by a 2 s
pause before the first key (no line marks the switch). The replay test
checks every awaited text against its source and that no step waits on a
`dispd` line; `qemu::replay` now meets a `Pause` as `run_until` does. Also:
`WAITING` says "Press Enter to try again."; one alias, `SetupMode`, for the
proto enum in `logind`; tests for the surviving mutants R7, B7 and O3
(`established_after_a_wait_says_what_was_waited_for`) and
`the_first_question_is_logged`; the echo gap reworded (the boots check the
log, not the screen); the zeroize claim narrowed to the password.

Guest checks queued: `normal-firstboot` and `normal-firstboot-cut` on
x86_64 and AArch64; the graphical image's greeter on a first-boot disk
(not scripted: by eye, the pointer to console 1, then the form after the
administrator is made).

### Rulings the owner has not yet seen (6M-3b-2)

The choices of the 6M-3 note that 6M-3b-2 builds (coordinator: every
choice at its default; not the owner's approval):

6. **Text consoles only; the graphical login screen points to console
   1.** The spec asks for minimal console provisioning. Rejected: a
   graphical setup form (a new `dispd` dialogue holding a password, for the
   same one-time step).
7. **The recovery menu keeps showing an established installation, and a
   fresh one gets no rescue route.** The rescue stage cannot write (K-R2,
   K-R4), so offering creation there would be false; showing "restart
   normally" needs a new public field on the rescue wire (a follow-up).
   K-R5 and the plan's 6J-7 and 6L-4 notes cite this choice.

Made while building 6M-3b-2, not in the note:

24. **The setup node's publisher and bind rule:** only `accountd` publishes
    the setup node (`SETUP_NODE_PUBLISHER`; not a path in it or above it,
    and `accountd` nothing but the node itself), and no supervisor's bind
    scope overlaps it (`/admin/accounts/setup`, a path in it, or above it:
    `/admin/accounts`, `/admin`), as now for `/admin/power` too: whoever
    published or bound it would receive the first administrator's
    password. This extends choice 14 (which named only the views).
25. **Every text console runs the dialogue, not console 1 alone.** The
    greeter points to console 1 for one clear instruction, but limiting the
    node to one console would be a console gate where the node is the
    authority (N10). Two consoles at once: one creates; the other, waiting
    (`BUSY`) or still at a question, is told once the first is made, says
    an administrator was created on another console and shows the login
    prompt.
26. **`logind` keeps `Established` for the boot; a view without the node
    is `Established`.** The state never goes back (K-R7), so asking at
    every login would be a round trip for nothing; a configuration with no
    setup node (sumi-config allows it only when `accountd` publishes none)
    falls back to login. Rejected: retrying `NOT_FOUND` forever (a
    configuration without the node would never show a login).
27. **Each field is checked as typed; two passwords that differ ask the
    password again, not the name.** A mistake costs no Argon2 run and
    keeps the name typed. Rejected: starting again at the name (the
    note's), which loses the name over a typo.
28. **`BUSY`, `Creating` and failures wait and ask the state again;**
    `Invalid` asks the name again. Rejected: retrying the creation (a
    failure after the save marker restarts `accountd`, whose start decides
    from the disk; a second `CREATE` could only be refused).
29. **The greeter learns `Setup` as a new last kind of the login wire,**
    and `logind` waits for the state before it connects the greeter.
    Rejected: a status text over `Ready` (the greeter would take a login it
    must refuse).
30. **The boots use a fixed test password typed as a secret,** forbidden
    in every log line, and make their first-boot disk only under a test
    boot's folder (`test_boot_disk`, the same guard as
    `remove_account_record`). Rejected: a generated password (the
    replay test could not pin the script).
31. **The read-back is `store::read_back`, a pure read** that refuses a
    record whose save is not finished (a marker present) and recovers
    nothing. `store::start` would have finished or dropped a save under the
    running program. Equivalent on success, since the save just finished.
32. **A pool from before 6M-3a started writable needs `PROVISION` to
    answer `OK`, or `accountd` exits 5** (6M-3b-1's table, row 2): one too
    full to commit the mark ends in the recovery console for missing
    accounts, where the base served it unmarked. Kept: the mark is what
    makes its rewinds safe, a pool that cannot commit cannot save an
    account change either, and the recovery console offers export. Pools
    are recreated at the Stage 6 merge anyway (6L-1). Rejected: serving
    unmarked on `NO_SPACE` (a writable installation with no completion
    evidence).

**Owner questions still open:** Q1 and Q2 (6M-3a), defaults in force.

## 6N · Qualification and closeout · R07, C01–C06, all rows

- [ ] Audit the matrix against implemented test names and candidate identity.
  Record held work explicitly. Run long campaigns only after authorization.
- [ ] Exercise architecture exchange, stopped-image oracles, original
  Phase 10 reboot and copy tests, both recovery journeys and all negative
  controls. Preserve evidence per case and investigate intermittent failures.
- [ ] Compare measured budgets and review severity dispositions. Update
  invariants, operator guidance and the Phase 10 handoff with demonstrated
  guarantees and residual limits. Keep physical qualification separate.
- [ ] Run the held 6H foreground fairness measurement (foreground
  latency under sustained scrub, repair and conversion) with 6N, on the
  separate test machine.

Close only after required evidence, including the authorized 24-hour run,
is complete. The optional 72-hour extension needs separate authorization.
No format freeze follows from closure.

## Moved to Stage 7

**Follow-up, 21 December 2026.** Read this handoff as the record at merge.
D30–D35 later deferred `kura copy-out` and existing-disk erase. The menu,
blank-disk installation and qualification remain in Stage 7.
The [Stage 7 plan](2026-12-21-sumi-kura-stage7-plan.md) tracks each item
and maps the provisional choices to the
[owner decisions](../specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions).
The [S3 follow-up](2026-12-21-sumi-s2-baseline.md#s3-follow-up) covers the
seven host failures. See [Stage 7D](2026-12-21-sumi-kura-stage7-qualification.md#stage-7d-action-checks)
for the recovery implementation of 6L-5 and trial control. Guest
qualification remains open.

2026-12-20. The owner ruled that Stage 6 stops after 6K-6a: "Finish
what's in flight right now. We are nearing credit limits too". What
follows moves to Stage 7, each piece as planned above unless it says
otherwise.

- **6K-6b: the run.** Run, Poll and Cancel on the export connection, the
  worker over a second read-only pool, the `Watch`. Fold in the round-3
  6K-1b minors held for it (the side-session note `kurafs-6k6-design.md`,
  "Folded-in minors": an `enum BlkNode` for the node and its reply floor,
  one of `OPEN_REPLY_NS`/`EXPORT_REPLY_FLOOR_NS`, the long lines, the
  `blk.rs` wording, the stale test comment, the inspection and probe stall
  bounds with `GetInfo`, attach and reads, the five probe lines in the
  module doc).
- **6K-6c: the menu flow** in `sumi-rescue` and the `rescue` program.
- **6K-6d: `kura copy-out`**, the boots and the FAT image for them, and
  the docs that close K-R5's amendment.
- **6L-5 (the rewind) and the rescue keep/discard action** (Q12): both
  wait on the write-window question (6J-7 ruling 1).
- **6M-4:** preserving reinstall. **6M-5:** erase-and-install.
  **6M-6:** the journey harness.
- **6N:** the campaigns and harness, written for and run on the owner's
  separate test machine.
- **Clean-up wave B:** the review minors of 6M-2, 6G-R, 6K-4b, 6M-3a,
  6K-1b, 6M-3b-1, 6M-3b-2 and 6K-6a. 6K-6a's: the refusal text at
  user-std/kurafsd/src/rescue.rs:693 (a lost `\` leaves 18 spaces in it);
  `target_parts(...).unwrap_or_default()` at rescue.rs:701; an owner
  admitting again gets `Busy` (user-std/kurafsd/src/export/wire.rs:392);
  no constant names the largest request. 6M-3b-2's: `Cause::text` for
  `explain` in docs/invariants.md (~1860); the `dispd` test's doc at
  login.rs:631; K-R7's Checked-by misses two tests; the paused "asked" log
  is untested; the `replay` doc at qemu.rs:1020; the `dispd` tripwire in
  `the_first_boot_scripts_take_only_their_own_logs` covers only
  Expect/Seen/Await steps; the second and cut first-boot scripts can lose
  the typed name if `accountd` has not answered `SETUP_STATE` within the
  2 s pause (the console pauses on `WAITING` and flushes the line).
  6K-6a's verifier: `select_public` takes a folder as reachable because
  the console's own lookup reached it (rescue.rs:687), so public files
  under a folder above that only uid or gid 90 may search (not `o+x`)
  would be exported — the public-only claims (K-E3, the spec's 6K-6a
  status) hold with that qualification until it is fixed; `ExportAsk::read`'s
  header-status check is untested; no `select_public` test for set-id,
  sticky or symlink entries; no known-answer vector pins `job_id`.
- **Sumi Edit preinstall after the merge into main.** Main's aca0f966
  preinstalled Edit on new interactive graphical disks on both
  architectures; carried onto 6M-2's seed path at the merge, it reaches
  only a fresh x86_64 `desktop --login` disk. AArch64 makes no such disk
  since 6F/6J-1 (launches attach the existing disk), and `kura-image`
  carries no applications (whether it should is for the owner). Restore
  or retire it, and run `desktop_editor_bundles` (ignored) once.
- **Known failing host tests, to investigate:** `sumi-kurafs`
  `list_splits_shared_subtrees_and_sparse_rewrites`,
  `service_wipes_do_not_cross_the_saved_volume_boundary`,
  `commits_draw_below_the_margin`,
  `a_bad_volume_id_counter_is_named_by_the_check`; `sumi-kurafs-serve`
  `a_full_pool_answers_no_space_and_recovers` (the cross-kind fix on
  ordinary pools is an owner decision); `xtask` `sync_retries_when_full`;
  `sumi-args` `command_help_has_sections_and_fits_the_console`.
- **Guest evidence owed.** No guest suite ran on the final Stage 6 tree,
  by the owner's choice ("Merge without"). Written, not run:
  `normal-firstboot`, `normal-firstboot-cut`, `rescue-export`,
  `rescue-export-pool`, the 6G-R boots' re-runs, `normal-noaccounts` and
  the x86 suite; and the Sumi-only mutants listed as owed in 6M-3 and
  6K-6a. The Stage 6 checks were host tests and guest `cargo check` builds
  only; no boot ran.
- **Owner questions open, each with its default in force:** G1 (the
  graphical recovery gap) and H1; 6J-7 Q12; the administrator-read
  password; the write window (6J-7 ruling 1); 6K-4b's cross-kind fix on
  ordinary pools; 6M-3 Q1 (`kura-image` first-boot by default; default
  no) and Q2 (a password minimum; default none); 6K-1 Q1 (the 5 s rescue
  wait with no export disk; default accepted); 6K-6 Q1–Q4 (public files
  only; the K-R4/K-R5 amendment; Cancel only; the derived job id). The
  defaults of the others are recorded where each question is asked
  above (G1/H1 with 6G-R; Q12, the write window and the
  administrator-read password, `ADMIN_READS`, with 6J-7; the cross-kind
  fix with 6K-4b). Rulings the
  owner has not seen: 6K-1b choices 1–11, the 6M-3 choices and rulings
  20–32, and 6K-6a's 13 choices.
