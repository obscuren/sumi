# Kura Stage 5 M — Interactive recovery implementation and acceptance plan

**16 December 2026 · M.1–M.7 implemented and qualified · Review follows**

[Recovery design and five screens](../specs/2026-12-15-sumi-kura-stage5-m-restore-design.md) ·
[Stage 5 plan and results](2026-12-15-sumi-kura-stage5-plan.md) ·
[Roadmap](2026-12-15-sumi-kura-desktop-roadmap.md)

Continue on `codex/kura-desktop-integration` in the existing worktree.
Baseline `ef04ef2b` contains L's independent evidence. K and L passed their remaining gates on 16 December before beginning
recovery. Never depend on purge to implement a restore. No changes to
`main`, a personal disk, account seeds or normal boot configuration.

## Delivery sequence

For each step write failing tests against the public boundary first,
implement the smallest complete behaviour, run the relevant host and
guest checks, and record the commit, commands, elapsed times, seeds,
measurements and remaining defects here. Commit and push separately on
the integration branch. Keep unfinished actions unreachable in production.
All guest demonstrations are automated. No manual testing by the owner.

| Step | Observable result | Acceptance |
|---|---|---|
| M.1 | Owner can review the design, five screens, safety boundaries and delivery gates. | Review below |
| M.2 | A library client lists accessible history and opens a pinned saved child after ancestor deletion. | AC01–04 |
| M.3 | A read-only recovery browser works in Fude and TTY, including preview and diff. | AC05–07 |
| M.4 | Files publish atomically and the previous unsnapshotted edit can be recovered. | AC08–12 |
| M.5 | A nested item or an entire folder recovers as one visible change. | AC13–15 |
| M.6 | The command, JSON and error contract work without a terminal. | AC16–18 |
| M.7 | Independent fault evidence, two real terminal paths, limits and operator documentation agree. | AC19–22 and repeat AC01–18 |

## M.1 · Design review

- [x] Record decisions A–H, the two comparison directions, historical
  permissions, missing parents, conflicts, command forms and shared API.
- [x] Specify the pre-image barrier, atomic publication, quota projections,
  concurrent-edit checks, failure outcomes and acceptance criteria.
- [x] Reconcile the original v2 deferral, Stage 5 documents, application
  roadmap and operator guidance. Leave current help and commands alone.
- [x] **Owner review before M.2.** Confirm or amend the proposals below.
  Record the decision and date here. No recovery implementation in M.1.

| Review topic | Proposed rule | Consequence |
|---|---|---|
| Undo scope | Save a manual point of the caller's destination home, protected through publication. | Later unrelated edits can grow the charge until explicit removal. Other volumes without ordinary save authority allow only safe creation. |
| Merge | Keep live conflicts unless the user selects saved files in the reviewed plan. Keep type conflicts intact. | Unattended merge is conservative and reports skips. Replacement can remove names after explicit review or consent. |
| Publication | Two durable steps for destruction, one for creation. Stream fresh allocations into an isolated transaction. | A failed replacement can leave a disclosed undo point. Never publish a partial folder. Measure bounds before exposure. |
| Automation | Select by full GUID. Support explicit `--yes`, optional `--expect` and read-only `--result`. | Scripts can bind a prior review and resolve a lost reply. No implicit interactive input. |

## M.2 · History and tree comparison

- [x] Introduce `user-std/sumi-recovery` in the workspace and host
  default members. Define typed paths, visible states, selection lifetime,
  pages, cancellation and errors. Test with an in-memory transport before
  wiring the scoped Sumi connection. No terminal or Files dependency.
- [x] Extend `crates/sumi-proto/src/kura.rs` and codec tests with a
  versioned recovery query for `VERSIONS`. Preserve the old query. Supply
  exact snapshot time, authorised labels, stable identity, kind, visible
  grouping and continuation. Reject malformed, oversized and forged calls
  in `user-std/kurafsd/src/conn.rs`.
- [x] Reuse `crates/sumi-kurafs-serve/src/tree/history.rs` and saved
  opens in `user-std/kurafsd/src/open.rs`. Resolve the surviving anchor,
  validate the suffix from the saved root and bind a reader in the same
  turn. Exercise scoped views, token expiry, pin limits, peer loss and
  drop versus trim. Check the existing copy-back and versions regressions.
- [x] Implement a cancellable iterative two-sided walk with a bounded
  stack, resumable pages and exact-name lookups. Keep saves selectable
  when a parent stat did not change. Check child permissions before
  producing comparisons. Instrument reads for a large sparse tree.

**Exit** — show a deleted grandchild and a deep-only change through the
library without eager file reads. An inaccessible save and an invented
ID have the same externally visible unavailable result.

**16 December 2026 · verification**

Added `sumi-recovery` and a separate versioned `BROWSE` query on
the directory connection. The server selects a saved view and pins
the exact GUID in one turn. One pin per connection, eight per UID,
64 per daemon and five minutes of inactivity bound the session. A
new request rechecks the opener, current anchor path and historical
permissions. A close drops the reader. A read carries at most 16 KiB.

A failing client and server test preceded implementation. The release
candidate passed 83 serving, 117 protocol, 13 daemon and two library
tests. These cover inaccessible ancestors including UID 0, missing
parents, gaps, stale cursors, direct IDs, active and dropped pins,
malformed requests, files with the same parent metadata and a deep
change with zero initial payload reads. Runtime selection, expiry and
peer death are also part of M.7. The first target build caught an
ordinal collision with directory watches. Browse now uses 0x1125
with a regression assertion. Strict host Clippy passed for serving
and the library.

## M.3 · Interactive browser, previews and diffs

- [x] Build a pure browser state machine and a thin terminal adapter in
  `user-std/tools`. Keep file classification, range reads and typed diffs
  in `sumi-recovery`. Separate selected point, selected child, scroll,
  request generation, comparison direction and focused pane.
- [x] Use `sumi-proto::term` and the existing job connection. Follow
  `user-std/rawcrash` and `termtest` for raw mode, resize and teardown.
  Handle fragmented escape sequences, key repeat, abort, loss of foreground,
  colour capability, tiny displays and selection changes during a read.
- [x] Test the five screen states against fixed clocks and data using
  `sumi-term` cells. Include mixed-width text, binary, huge lines, missing
  final newlines and adversarial content. Disable actual publication until
  its server gate passes. Test confirmation with a fake transport only.
- [x] Run an instrumented read-only client through a desktop Fude session
  and a console job. Check live resize and return to a working shell,
  including client failure. Confirm no request capable of writing is sent.

**Exit** — both terminal paths show the selected saved bytes, saved-to-live
diff and mode-specific folder preview. Repeated navigation stays bounded.

**16 December 2026 · verification**

The read-only `kura restore PATH` frontend uses the Sumi standard
library job terminal (GetModes, SetModes, resize events, timed input)
and an alternate-screen guard. Its host tests use the same terminal
grid as the desktop. Four library and four command tests passed,
including control and bidi escaping, binary offsets, split keys, small
screens, confirmation defaults, multi-hunk ranges and final newlines.
The client and server passed strict Clippy.

A disposable instrumented login image ran the command from Fude on
console 2. A test-only probe checked the frame contained the original
saved bytes, then D showed the changed line with a plus sign. Q exited
zero and the next shell command printed `shell-ok`. Guest elapsed 15.4 s.
An earlier probe tried the restricted system log. The passing run used
the guest checker instead. No production frame logging was added. The
desktop session, forced termination and write confirmations are exercised
as part of integrated M.7 qualification.

## M.4 · Files, publication and undo

- [x] Write an independent before/after model in `crates/sumi-kurafs/src/tests`.
  Include accepted but uncommitted writes. Inject failures immediately
  before and after the undo barrier before implementing the happy path.
- [x] Specify record layout, bounds and feature fencing alongside the
  [current layout](../specs/2026-12-15-sumi-kura-stage5-layout.md).
  Extend `snapshot/journal.rs`, decoding, checker, space reconstruction,
  host open and guest open together. Exercise malformed receipts and
  unknown features. Respect the existing K maintenance gate. No automatic
  conversion of persistent disks.
- [x] Add service-side planning alongside `tree/history.rs`. Bind both
  scoped ends, principal, policy, content generations, absence and parent
  revisions. Test the ordinary permission checks at plan and consumption,
  including dirty edits between calls. Expire a plan on lost authority.
- [x] Implement isolated admission and final publication in the engine
  using `pool/projection.rs`, `pool.rs`, `store.rs`, `data.rs`, `quota.rs`
  and the snapshot engine. Prove a private write cannot reuse a protected
  extent. Include manual charge, result records and worst-case temporary
  demand in the reservation. Exclude ordinary auto-commit and pressure
  retry inside the private writer. Bound each step and abort safely.
- [x] Commit the undo point and prepared record together where required.
  Pin until settled. Verify the complete displaced contents through that
  point before writing a replacement. Test damage discovered after saving
  and a scoped client that lacks permission to create a home snapshot.
  Stream from a verified saved reader into fresh
  allocations. Preserve holes and caller-safe metadata. Publish once with
  the final receipt. Test name collisions, alternate destination, absent
  targets, missing parents, lost replies, source deletion attempts and
  authority revocation. Verify restore of the actual undo point.
- [x] Measure peak frames, private allocations, writer exclusion and
  response time under concurrent ordinary I/O. Establish enforced bounds
  and a documented over-budget refusal before enabling file writes.

**Exit** — pass AC08–12 including files beyond the small-document limit.
No stale plan, disk fault or quota refusal can destroy an edit the
writer accepted after the last snapshot.

**16 December 2026 · verification**

`Pool::preview_recovery` simulates the prepared and final commits,
including quotas. The actual operation uses an exclusive serving turn
and the existing CoW writer with rewind shortening disabled. No client
wait occurs in this turn. A failure once the real writer starts stops
the mount for authoritative reopen. Recovery receipts are described
in [the layout](../specs/2026-12-15-sumi-kura-stage5-layout.md).

The new service tests reject missing home authority and same-size edits
between plan and apply. Engine tests cover unsynced data, a second undo,
a sparse copy, collision, quota refusal and reply replay. An early
reopen failure exposed the missing checker feature mask bit. After
correction, seed `0x54a9` exercised 24 file publication cuts, observing
seven untouched, 15 prepared and two completed states. All retained the
expected bytes. The separately selected 8 MiB copy on a 256 MiB SimDisk
took 53.9 ms for projection and publication, then passed byte comparison
and a clean walk after reopen. Routine regression passed 263 engine,
85 serving and 118 protocol tests. The Sumi image built and strict
Clippy passed. Guest service latency and pressure remain M.7 checks.

## M.5 · Folder recovery

- [x] Expand the change model to include empty folders, metadata changes,
  type changes, saved-only and live-only subtrees and per-file decisions.
  Drive preview and execution from the same immutable plan. Make every
  removal inspectable before interactive acceptance. Changing mode or any
  decision discards the prior token and regenerates costs and effects.
- [x] Extend the private writer using `dir.rs` and `object.rs`. Check
  every right and operation bound before mutation. Handle non-empty
  replacement inside the private tree. Retire only displaced objects.
  Validate parent link counts, cookies, clone sharing, retained history,
  owner indexes, dead lists, charges and sparse extents. Ensure a live
  handle can never acquire a newly restored object by ID reuse.
- [x] Revalidate the entire destination, including unchanged descendants
  and parent bindings. Integrate `tree/watches.rs`. Inject concurrent
  writes through already-open handles, creation inside a reviewed folder,
  rename away and back, mode changes, stale scans and watch overflow.
- [x] Repeat file failure tests for nested copy, exact replacement,
  merge, an individual child and recreated parents. Measure the agreed
  maximum transaction. Reject partial coverage and unbounded writer
  pauses. If the private writer cannot meet the bounds, return for design
  review before adding persistent staging.

**Exit** — readers and reboot observe one complete tree. Merge keeps
unrelated live identities. Restoring the pre-image recovers every
overwritten file and every removed branch.

**16 December 2026 · verification**

The planner walks both trees by name, checks each component and binds
metadata and object versions before generating bottom-up removals and
top-down creates. A merge retains the live identity for unchanged files
and all type conflicts. The default keeps differing live files. The
protocol also accepts sorted individual choices or all differing files.
Changing a merge always protects the pre-merge state, including additions
alone. A no-op needs no new point. Every change invalidates volume watches.

The first 1,000-entry test over-reserved per-operation split estimates.
One enforced reservation across large batches plus a full dry run now
passes on 256 MiB SimDisk (15 ms for 1,000 directories, 60 ms for the
separate 8 MiB file). Service tests cover sibling copy under two missing
parents, refusal without consent, inaccessible saved children, a deep
same-length race, an empty folder, a type clash, one selected conflict,
retained identities and undo after reopen. The nested trace checked 24
replace, 12 copy and 24 merge cuts plus 24 file cuts with a physical walk.
These are host measurements. Real writer latency, terminal review and
remaining adversarial cases belong to M.6 and M.7.

## M.6 · Scripting and CLI integration

- [x] Extend `user-std/tools/src/specs.rs`, `user-std/tools/src/bin/kura.rs` and
  `sumi-args` tests. Route `restore` before the current snap-only
  validation of `--list`. Keep structured help with separate commands
  and options. Validate the complete action matrix and `--`. Retest
  existing snap, versions, quota, volume and clean forms.
- [x] Connect the terminal frontend and scripts to the same library.
  Detect terminal input and output separately. Bind confirmations to the
  reviewed plan, invalidate approval on change and never consume piped
  text as consent. Keep `--to` exclusive. Preserve separate operation
  and point IDs. Run scripts against the same permission fixtures.
- [x] Freeze versioned JSON lines, safe text output and exit codes with
  fixtures. Test control bytes, large numbers, missing UTC, no results,
  stale cursors, truncated streams, skips, incomplete comparisons,
  cancellation and result lookup after a lost reply. Verify invalid
  commands with a transport that fails on any attempted mutation.

**Exit** — a script can enumerate, select, inspect, copy, replace, merge
and verify the outcome. A failed parse, comparison or consent check never
creates a file, parent, snapshot or operation record.

**16 December 2026 · verification**

The restore grammar is isolated ahead of generic argument parsing so it
can reject duplicate and foreign flags before opening the namespace.
Tests live with the parser. Host recovery, tools library and kura suites
passed (4 + 8 + 8). Strict host Clippy passed. The Sumi build and
separate disposable login runs exercised the following paths.

* Read a GUID from a Fude pipeline. Preview saved text, emit a unified
  diff and parse all six records using an independent JSON reader. Copy
  to a new name, replace and read the changed bytes from the undo point.
* Observe the real alternate screen in a test-only build. Check history,
  diff direction, removal acknowledgement and Cancel before accepting.
  Verify shell return status, live bytes and undo bytes (19.8 s boot).
* Diff a folder and use the returned merge hash. Restore a missing file,
  retain an edited file and a live-only entry. A now-stale replace hash
  refused with exit 4. A new exact plan succeeded. Query its operation
  and require exit zero (55.8 s boot). The first harness used the wrong
  column for the operation ID and correctly received a usage error.

Receipt lookup reports durable facts. Transient per-operation counts are
null after lookup. Loss of a reply is reconciled by query, never replay.
Remaining fault scenarios and cross-terminal qualification follow.

## M.7 · Qualification and handoff

- [x] Use independent SimDisk state and physical ownership models.
  Capture all writes and flushes for short traces. Interrupt every
  barrier, exercise slot refusal, old timed twins, duplicate loss, failed
  final flush and dropped replies. Reopen each image twice. Verify the
  operation, unrelated sentinel, historical roots, holders, owner and
  accounting projections and the absence of leaked reservations.
- [x] Extend `user-std/kurafstest`, `xtask/src/main.rs` and desktop
  test drivers. Boot disposable two-user images through real Fude and TTY
  sessions. Exercise resize, abort, confirmed writes, shutdown, failed
  client, killed guest, restart and permission denial. Compare visible
  cells with the five examples and read back actual bytes independently.
- [x] Run the opt-in fault and pressure matrix. Record the machine,
  pool size, history depth, input counts, time, high-water memory,
  allocations, writer exclusion, first-page and cancel latency. Check the
  boot image and service budgets against L on the 512 MiB machine. Treat
  starvation, leaks, ambiguous results and unchecked limits as blockers.
- [x] Update `docs/kura.md` with executable examples, exact undo scope,
  charges and release, conflict table, safe JSON use, failure handling
  and limits. Update `docs/invariants.md`, the disk layout, master plan,
  follow-ups and roadmap with measured evidence. Retain the K purge
  fence and rerun its interaction with M. Conduct the thorough KuraFS
  review after M and before Stage 6. Do not mark Stage 5 complete with an open gate.

**16 December 2026 · verification**

The delivery commits on the integration branch are `db9064c9` (M.1),
`8838ae3e` (M.2), `951749b2` (M.3), `0f2e24d0` (M.4), `53e5e9aa`
(M.5) and `b73ec9a6` (M.6). M.7 adds the tests below, the scoped
worker, the uncached pre-image check and the operator guide.
All tests used SimDisk or disposable guest images with automated accounts.

### Evidence by criterion

| Criteria | Evidence |
|---|---|
| AC01–04 | In-memory history pages and service tests cover clock regression, equal times, multiple labels, identical rewrites, gap boundaries, aliases, renamed and deleted parents, permission filtering and stale selection. An exact selection pins the root. Host daemon tests verify the 120 s approval and 300 s pin boundaries and that disconnect releases the pin. The picker alone can filter siblings. Recursive comparisons and recovery refuse hidden children. |
| AC05–07 | Terminal cell tests exercise the five screen types, narrow layout, default Cancel, fragmented keys and missing final newlines. Tests cover invalid UTF-8, NUL, hostile controls, literal escape notation and incomplete comparisons. Each selection reads synchronously. A failed fetch clears the old selection. See guest exercises below. |
| AC08–12 | Tests cover copy naming through candidate 1,000, explicit collision, sparse representation, dirty pre-image, restoration of the pre-image, no save authority, disconnected source and alternate destination changes. Quota, manual catalogue and manifest refusal make no writes. Full 128 and 256 MiB fragmented media leave all 32 points, ring and live bytes unchanged. The last permissible operation age is 511 commits. No new publication at 512. |
| AC13–15 | File and folder models cover file/directory conflicts, empty folders, mixed conflict choices, a readable child alone, parent recreation and a nested destination edit. Check the original object is inaccessible after replacement, the retained sibling is unchanged and active watches receive terminal invalidation. The independent 1,000-entry and 8 MiB readbacks run on both SimDisk and Sumi. |
| AC16–18 | CLI argument and truncated-stream tests run in the host suite. M.6 exercised exact IDs, script consent, live-only names, stale hashes, fresh merge and receipt lookup from Fude. JSON and cancellation checks are described below. |
| AC19–20 | Seed `0x54a9` records 24 file cuts. Seed `0xb194` adds 24 nested replacement cuts, 12 copy cuts with missing parents and 24 merge cuts. Separate runs inject each of four failed flushes with seeds `0x6510–0x6512` and refusal of both copies of a ring slot at each barrier. Check receipts, sentinels, selected and displaced bytes, then reopen and walk the pool. Force damage to selected, displaced and newly saved data. Decoder cases cover truncation, torn IDs, invalid phases, stale generation and malformed destinations. An active selection blocks purge. After release an authorised purge removes both payloads from the raw image and all accessible roots, preserving a sibling. Receipts outlive removed points and grant no access. |
| AC21–22 | See the guest runs, resource measurements, default suite and separate extended qualification below. |

### Findings during qualification

- An ordinary group sync during confirmation invalidated a plan despite
  unchanged reviewed bytes. Allow a bounded commit gap. Rebuild under
  writer exclusion, including the next undo number and full target digest.
- An inline pre-image could be verified against a cached writer leaf
  even after both newly persisted copies became unreadable. The fault
  test initially returned success. A fresh read-only open now verifies
  the generation, receipt, undo snapshot and displaced data before any
  removal. Under the same fault it stops at prepared with the edit intact.
- A damaged merge receipt lacking both undo fields passed decoding.
  Require both fields for merge and preparation and reject invalid UTF-8
  locations. A failed re-selection could retain the former client choice.
  Clear old selections before use and limit each navigation fetch to
  eight saved members, even with many collapsed saves.
- Serving publication synchronously blocked unrelated reads for up to
  409 ms on the folder and 1,232 ms on the file. The scoped worker
  leaves the server reading the old, read-only view with repairs blocked.
  On the first repeat, worst observed reads took 9.42 and 5.30 ms.
  The pressure fixture now counts reads **during** review and apply.
  A reader running only during startup fails the progress check.

### Pressure measurements

A separate `cargo xtask desktop-pressure` used a fresh 128 MiB disk
in the four-core, 512 MiB Sumi guest on an arm64 host. A measurement-only
build in the disposable checkout used the existing `consoled` counting
allocator in `kurafsd`. These numbers include successful application
reads and actual disk I/O. They are samples on this machine.

| Request | First page | Review | Apply | Release pin | Other reads during review and apply | Slowest read | Peak service heap |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1,000 files | 3.34 ms | 149.60 ms | 265.32 ms | 0.44 ms | 51 | 3.46 ms | 7,134,144 B |
| 8 MiB data | 0.73 ms | 402.84 ms | 815.48 ms | 0.28 ms | 153 | 14.50 ms | 11,869,312 B |

The longest measured writer exclusion was 814.94 ms. Ordinary writes
and new historical opens can receive busy during that interval. Idle
connections cost 857 bytes each in the host allocation test with 256
opens, below the 2,048-byte target. The peak **sampled whole root job**
was 55,401 of 94,691 frames. Sampling can miss transient peaks. The
desktop file replacement took 93.08 ms in the service and peaked at
677,920 B of live heap. Its separate plan requests took 68.33 and
41.37 ms. A warm reset, fresh login and clean power-off retained the
expected bytes, the single dirty undo, and the denial in the other user's
home. The offline checker verified 10,618 blocks. The free count matched
at 5,298 with no repairs, damage, leaks or double use.

A half-screen snap, maximise and return to normal kept the selected GUID
and `original` inline preview. Ctrl+C from the preview returned input to
Fude. An ordinary shell command then wrote `returned`, checked independently
on the stopped pool. The confirmation screenshot showed Cancel selected.
The test client and allocator probe are absent from ordinary boot images.

### Script and terminal evidence

A separate 94.1 s console boot drove the ordinary command through Fude.
The first harness could truncate a long JSON line at the diagnostic
log limit and assumed a particular order between two files written
within a 200 ms poll. Neither was a safe oracle. A disposable checker
then sent each ASCII JSON line in 108-byte fragments, with ordered
independent checks. Python's JSON decoder parsed all 23 records from
eight requests. It verified the schema, end markers, exact saved and
current diff data, comparison hash, missing-consent error, copy, merge
skip, replacement and matching durable fields on receipt lookup.
An `echo yes` pipeline refused replacement with exit 2. A bare invocation
with closed input returned 2. Readback of the live edit agreed before
and after each refusal. Merge added the missing child and kept the
edited and live-only entries. The replacement and independent copy both
contained the saved bytes. Ctrl+C and Q each returned to a functioning
console. The checker, allocator and temporary script edits were removed
and compared byte-for-byte with the worktree before the final OS run.

### Scope of the evidence

The writer can pause ordinary mutations while it prepares or commits.
This release bounds work by request size and service resources. Timings
are measurements, without a hard wall-clock guarantee under arbitrary
device delay. The 8 MiB data cap bounds allocated file payload. The
private tree, metadata and projected writes use additional heap. A
selected subtree must fit in one atomic publication. For a very large
folder, select a child or a smaller subtree.

The host suite injects request, read, flush, slot and power failures.
The guest runs test both terminal paths, peer cleanup, a host kill of
the VM, reboot and shutdown. Forced terminal job death is covered by
the existing terminal crash suite. It is separate from the restore
program's own Ctrl+C and quit tests. No concurrent preview replies can
arrive out of order because one synchronous request owns the selection.
This evidence does not establish safety against a device that falsely
acknowledges flushes, malicious firmware or a future unsupported format.

### Regression runs

The first automated `cargo xtask test --jobs 4` passed in 934.2 s
(700.4 s of boots, 2,323 host tests, 457 kernel tests, ten extended
tests skipped). Its 151.6 s login persistence test verified the saved
copy, exact replacement and undo through guest loss and restart. The
103.4 s desktop power test included independent user denial. Both
stopped images passed `kura-check`, with 4,903 and 4,273 blocks checked.
Strict Clippy passed for the engine, serving library, daemon, recovery
library and CLI. The protocol crate's ordinary Clippy check reports one
existing `manual_is_multiple_of` warning in `privilege.rs` outside the
recovery code. Its 118 tests passed.

The final build passed `cargo xtask test --jobs 4` in 902.5 s
(691.6 s of boots). The host suites passed 2,333 tests and excluded
all ten extended engine tests. The kernel reported 457 passed. The
152.0 s persistence run recovered `original` through the normal TTY
browser, verified the dirty undo and saved copy, exercised purge, killed
the guest and checked restart on the same disk. The desktop power run
passed in 103.2 s. Independent read-only checks after shutdown verified
4,904 and 4,274 blocks respectively. Both matched the recorded free count
and reported no repairs, damage, leaks or double use.

The explicitly selected M tests including both size cases passed,
as did the expanded fragmented-media cases. The full opt-in L repeat
started against the earlier M engine build, independently of both normal
runs. Its first seven tests including the 100,000-operation model passed
before this commit. Record the complete run separately in the KuraFS
review. It does not replace the targeted tests of subsequent changes.

## Acceptance criteria

These are the original scenarios. The evidence by criterion above and the
verification notes for each step describe what ran. Review coverage and
remaining limits separately from the implementation checklist.

| ID | Exercise | Required result |
|---|---|---|
| AC01 | Equal successive saves, an equal live file, different labels, same timestamps, clock regression, identical-byte rewrite, rename, delete and recreation across a page boundary. | Order follows cuts. Collapse only adjacent equal visible file states. Every visible saved GUID selects its exact member. A visible gap breaks the group. |
| AC02 | Remove two ancestors. Recover a nested child. Repeat with a denied saved component, inaccessible live anchor, guessed ID, different opener and reused account name. | The nearest authorised anchor works. No bypass, hidden row, count, label, comparison or diagnostic leak. |
| AC03 | Change only a grandchild, leave parent inode metadata unchanged and force directory cookie collisions. Stop after the first page. | Both cuts are selectable. Full comparison finds the change. Instrumentation shows bounded initial work and no eager payload scan. |
| AC04 | Remove or pressure-trim the selection, drop its client, change the catalogue between pages and restart the service. | Pinned input survives while used. Resources return after close. Stale sessions cannot silently select another version. |
| AC05 | Drive all five screens, keys, scrolling, narrow and wide resize, slow out-of-order preview reads, quit, Ctrl+C and abrupt termination on both terminals. | Selection, direction and confirmed target agree. No stale preview. A subsequent shell command echoes, renders and runs correctly. |
| AC06 | Compare saved “three” with live “five”, empty files, no final newline, wide text, invalid UTF-8, NUL and oversize inputs. | Saved is minus, current is plus. Hex, offsets and limits are correct. A matching prefix cannot certify equality. |
| AC07 | Place ESC, OSC, CSI, C1, bidi controls and newlines in all supported input fields. Repeat in monochrome and redirected output. | Only trusted rendering changes terminal state. Names cannot forge rows, confirmation prompts, path tokens or JSON records. |
| AC08 | Copy `notes.txt`, `.profile`, a multi-dot file and a sparse file larger than 96 KiB. Race a collision, exhaust suffixes and try an existing `--to`. | Names follow the design. No clobber, silent truncation, incomplete bytes or allocated holes. |
| AC09 | Write B after snapshot A without an explicit sync. Restore A in place, reboot, then recover B from the returned undo ID. | A is complete. Undo contains exact B and its original metadata. Recovering B protects A in turn. No history disappears under pressure. |
| AC10 | Exhaust manual slots, quota, scratch and free space separately. Attempt replacement outside ordinary save authority. | No unprotected write or automatic fallback. Offer copy with independent admission. Show any retained point and reconcile exact charges. |
| AC11 | Race a same-length write with restored mtime, an ancestor swap, delete and recreate, chmod, home removal and view change between review and execution. | Stale or denied before publication. Preserve the intervening edit. An old open handle cannot target the new object. |
| AC12 | Lose replies at the save and final commit, repeat an operation ID and alter its caller or arguments. Query after expiry. | Report saved only or the original outcome. No second charge, name or overwrite. Reject forged and expired replay. |
| AC13 | Save a folder, edit common files, create live-only nested files, remove a saved branch and introduce a file/directory mismatch. | Exact preview enumerates all losses. Merge preview keeps live-only entries and conflicts by default. Published results match each chosen plan exactly. |
| AC14 | Restore just one saved child, restore a complete folder beside the original, recreate missing parents and cancel each operation. | Only selected entries change. No partial parent chains, fabricated privilege or writes through special nodes. |
| AC15 | Restore a folder of at least 1,000 entries and a file of at least 8 MiB on an adequately provisioned pool. Watch continuously and test over-budget inputs. | No visible prefix, staging name or missed terminal invalidation. Retained objects keep identity. Over-budget requests refuse safely. |
| AC16 | Pipe `yes`, close stdin, redirect one stream, omit selectors or actions, mix flags or use `--json` without unattended consent. | Usage or consent error and zero writes. No mode changes, prompts or escape sequences in pipelines. |
| AC17 | Run every valid command and parse the output using an independent reader. Include missing times, grouped saves, partial diff, kept conflicts and a broken pipe. | Stable schema, exact wide values, direction, exit code and completion marker. Missing trailer cannot be mistaken for a complete result. |
| AC18 | Obtain a comparison hash, change a deep live entry and retry with `--expect` and `--yes`. Exercise unattended merge and explicit copy. | Changed review fails. Fresh merge preserves conflicts and reports skips. Copy cannot overwrite. |
| AC19 | Cut power across preparation, private writes, root publication, retries and final acknowledgement. Restart twice without host reseeding. | Whole old or whole new result at every cut. Every new destructive result has its durable pre-image. No accidental replay, leak or unrelated loss. |
| AC20 | Damage the selected save, newly written undo data, receipt, mapping, allocation or maintenance evidence. Force quota and trim during restore. | No promotion of corrupt data, unsafe reuse, bypass of the K fence, uncharged history or false success. Verify with a physical walk and independent content oracle. |
| AC21 | Run real Fude and TTY recovery, guest kill, restart and offline checks on the same disposable disks. Exercise separate users including denial. | Both frontends recover the same bytes and enforce the same permissions. No user intervention, personal accounts or persistent development disk involved. |
| AC22 | Compare default test discovery, elapsed times, service budgets and separate extended results with L. | Routine tests retain quick targeted coverage. Long fault sweeps, soaks and pressure boots run only by explicit selection. Record numerical results and any regressions. |

## Test selection

Run the targeted host suites from the repository root.

```sh
cargo test --locked --offline -p sumi-proto -p sumi-kurafs -p sumi-kurafs-serve -p xtask
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p sumi-recovery -p tools
```

Use small deterministic traces and a few representative cuts by default.
Keep extended cases explicitly ignored with a reason and a dedicated
filter. Compare the ordinary test list with the ignored list. Ensure
`cargo xtask test --jobs 4` never opts into the extended cases. Run the
[separate L qualification](2026-12-15-sumi-kura-stage5-plan.md#opt-in-release-qualification)
and the M.7 checks below on disposable pools.

```sh
cargo test --locked --offline --release -p sumi-kurafs --lib tests::snapshot::recovery -- --include-ignored --nocapture
cargo test --locked --offline --release -p sumi-kurafs --lib tests::snapshot::quota::full_pool_recovery -- --ignored --exact
cargo xtask desktop-pressure
```

Check stopped images with `cargo xtask kura-check`
and the independent expected-content model. A structurally clean pool
alone cannot prove recovery of acknowledged data.
