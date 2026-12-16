# Kura Stage 5 M — Interactive file and folder recovery

**M.1 · 15 December 2026 · Approved 16 December 2026**

[Implementation and acceptance](../plans/2026-12-15-sumi-kura-stage5-m-restore-plan.md) ·
[Stage 5](2026-12-15-sumi-kura-stage5-design.md) ·
[Original Kura design](2026-12-11-sumi-phase10-kurafs-design.md) ·
[Current operator guide](../../kura.md)

The owner moved `kura restore PATH` into Stage 5 after L. The experience
below and the implementation sequence are approved. K and L passed
before M.2. The full KuraFS review follows M and precedes Stage 6.

## 1. What the user can do

| Decision | Required behaviour |
|---|---|
| A | Browse accessible versions in a full-screen, scrollable, resizable Fude or TTY session. Inspect saved trees and compare against live data. |
| B | Restore beside the original by default. Keep the extension and never clobber another name. |
| C | Protect the exact current state before destructive publication, including changes since the last snapshot. Offer a copy if undo cannot be guaranteed. |
| D | Select a file, nested entry or entire folder. Copy, replace exactly or merge folders. Show what disappears and protect conflicting data. |
| E | Recover a deleted path from its nearest surviving ancestor. Offer to recreate missing parents. |
| F | Support explicit, scriptable selection, listing, preview, diff and recovery with stable IDs and JSON. Require explicit consent for unattended destructive writes. |
| G | Bound previews and diffs. Show binary metadata and hex. Treat all names, labels and content as untrusted terminal data. |
| H | Share one ordinary `sumi-std` recovery library between `kura` and the future Phase 10 Files application. |

Recovery follows **a path at a saved point**. A rename leaves history at
the old path. A replacement can have the same name and different identity.
There is no rewind of other paths, undelete from freed sectors, repair,
purge, cross-pool transfer or graphical Files implementation in M.

## 2. A session

These five screens are the owner's visual reference. The data is
illustrative. Use the user's local time in the browser, show the zone
and precise timestamp in details and retain UTC for machine output.
The numbers are short display IDs. Details expose the full stable ID.

### History and inline preview

`kura restore ~/Documents/notes.txt` opens the browser. Refresh the
bounded inline preview on selection. Cancel stale reads so a late reply
cannot put the wrong contents under the highlighted row.

```text
  Kura — Restore
  ~/Documents/notes.txt

  CURRENT     Today, 14:32                    4.2 KiB

  PREVIOUS VERSIONS
    #184      Today, 14:00                    4.1 KiB
  ▸ #183      Today, 13:00                    3.8 KiB
    #182      Today, 12:00                    3.6 KiB
    #176      Yesterday, 18:00                3.1 KiB
    #164      12 Dec 2026, 09:00              2.4 KiB
              Before project rewrite

  ── Preview ──────────────────────────────────────

  Project notes
  ─────────────
  The first release should include the following
  features...

  ─────────────────────────────────────────────────
  ↑↓ Select   Enter Preview   D Diff   R Restore
  C Restore copy   Q Quit
```

### File diff

D answers **what changed since this save?** Removed lines are from
the saved file. Added lines are in the current file.

```diff
  #183 → Current

  Project notes

- The first release should include three features.
+ The first release should include five features.

+ Networking
+ Package management
```

### Restore confirmation

R starts with the safe destination selected. Show the preservation
promise for in-place replacement only when undo is available. If it is
unavailable, disable that action and explain the safe copy option.

```text
  Restore notes.txt?

  Selected version    Today, 13:00
  Current version     Today, 14:32

  Your current version will be preserved
  and can be restored later.

    Restore in place
  ▸ Restore as a copy
    Cancel
```

After choosing the default and confirming, both files exist.

```text
notes.txt
notes (restored 2026-12-15 13-00).txt
```

### Deleted file

`kura restore ~/Documents/deleted.txt` retains the same navigation.

```text
  Kura — Restore
  ~/Documents/deleted.txt

  CURRENT     Deleted

  PREVIOUS VERSIONS
  ▸ #183      Today, 13:00                    3.8 KiB
    #182      Today, 12:00                    3.6 KiB
    #176      Yesterday, 18:00                3.1 KiB
```

### Folder browser

After selecting a point in `kura restore ~/Projects/sumi`, the folder
view answers **what would this recovery do?** Label the mode on screen.
The example shows part of an exact replacement plan.

```text
  ~/Projects/sumi — Today, 13:00

  COMPARED WITH CURRENT

    ~  Cargo.toml                  Modified
    ▸  src/                        Modified
       README.md                   Unchanged
    +  LICENSE                     Will be restored
    -  temporary.log               Will be removed

  12 modified   3 restored   1 removed

  Enter Browse   D Diff   R Restore   C Copy
```

Under Merge, `temporary.log` changes to “Kept” and the removal count
drops to zero. Copy shows a new tree and no changes to the original.
Entering a file diff always restores the **saved → current** heading.

### Interaction rules

Start on the newest accessible saved version. Show the live state separately
as current, deleted, different type or unavailable. An inaccessible entry
must never be reported as deleted. An empty list explains that no readable
versions were found. Never select live as a restore source.

- Up and Down select, Page Up and Page Down scroll, Home returns to the
  beginning. Enter opens a preview or a saved directory. Left or Esc backs
  out one level. Keep the snapshot fixed while descending. Show the exact
  saved path and proposed live counterpart of a selected child.
- D compares the selection with live. For a folder show a recursive,
  expandable comparison with added, changed, type conflict, unchanged and
  live-only entries. Enter on a file opens its diff. A changed live
  revision invalidates the comparison and any pending confirmation.
- C prepares a copy. R opens the action menu with **Restore as a copy**
  selected. Show the destination, saved ID, time, expected space, undo
  cost and consequences before writing. Choosing an in-place action
  opens a separate confirmation with Cancel selected. Never accept
  queued selection keys as confirmation.
- Q quits. Esc or Ctrl+C cancels work before publication. Once commit may
  have started, show the operation ID and reconcile its outcome. Do not
  announce cancellation until the service confirms it.
- Reflow on resize, keeping selection by ID and path. In a tiny window
  show a compact read-only view with quit and resize guidance. Use the
  foreground job's `tty`, saved modes, raw input, alternate screen and
  resize notifications. Restore modes, attributes, cursor and screen on
  every exit. Verify job cleanup after a crash. Never hold a writer while
  waiting for input, a resize, paging or terminal output.

## 3. History, identity and access

Use [the history tree](../../../crates/sumi-kurafs-serve/src/tree/history.rs)
and [VERSIONS](../../../crates/sumi-proto/src/kura.rs). Today the request
accepts one child name and a cursor on a live parent. It compares with live,
can omit a matching cut and only knows that child's inode. Its row lacks
explicit snapshot time and label. Parsing the rendered `.versions` name
would lose information. Directory timestamps cannot prove tree equality.

1. Normalise against the caller's working directory and resolve through
   the caller's namespace. Stop at the deepest accessible live **directory**
   above the requested entry. Carry the remaining checked components. Only
   actual absence permits walking back. Denial, a non-directory in the
   middle, a mount boundary or an I/O failure cannot become a missing
   directory. Reject virtual `.versions` in input, synthetic roots, private
   service volumes and ambiguous bindings. Never traverse a link. An
   unsupported kind or unrepresentable name blocks a whole-tree write.
2. Walk each candidate saved tree from its own volume root using the
   authenticated opener. Enforce live anchor access, historical search
   at every component, read and search to enumerate directories, and
   read on the file. Preserve Stage 5's F1 rules, including no UID 0
   exception. Apply them to direct IDs, paging, children, previews, diffs
   and undo. Recheck the current caller and live authority for new work.
   A passed descriptor cannot grant an independent restore authority.
3. Return only accessible points, newest by cut then number. Use the
   snapshot GUID as `--from ID` (32 lowercase hex digits), scoped to the
   resolved source volume. Bind pool UUID, volume UUID, point number,
   GUID, cut and component sequence internally. Numbers, labels, list
   positions and timestamps cannot select a different point. No fallback
   to the latest. Display local time or unknown, kind, authorised label, size
   in bytes for files and an explicit folder marker with totals only
   after a complete authorised walk.
4. Extend `VERSIONS` with a separate bounded recovery query, preserving
   the original `kura versions` semantics. Page saved candidates lazily.
   Collapse adjacent accessible equal file states using volume, object,
   data generation and visible metadata. Preserve all member IDs, times
   and labels on expansion, including a save equal to live. Visible
   absence breaks a run. Skip hidden states without leaking names, counts,
   differences or the existence of a gap. Never use payload hashes to
   collapse distinct writes. Cursors bind the caller, anchor, path,
   catalogue and live revision. On stale pages discard the partial
   comparison and refresh, keeping selection only by exact identity.
   For a collapsed row, Right expands it so each labelled save can be
   selected. The newest member is the initial choice.
5. Keep every accessible folder cut selectable. Compare descendants
   lazily against the next newer visible state or live using bounded
   directory pages and lookups by exact name in both directions. Directory
   cookies are traversal positions. Never pair entries by cookie or infer
   equality from a parent's stat. Include empty directories and deep
   content or mode changes. Mark unexamined branches pending. Apply the
   same visibility filter on both sides before emitting any comparison.
   Compare all relevant bytes or use proven immutable extent identity
   before declaring file equality. Treat unchecked content as unknown.
   If a complete review cannot be authorised, refuse a recursive write
   without identifying a hidden entry. A readable child remains selectable.
6. Select by resolving the ID to the same read-only `.versions` view and
   acquiring a `SnapshotReader` in one server turn. Keep it through the
   last preview, plan or operation using it. Bound pins per connection,
   principal and service. Skip under pressure, reject removal while in
   use. Drop on cancellation, close or peer death after any admitted
   commit settles. Restart invalidates sessions. Reopen by verified ID.
   Never substitute the executable version cache for a snapshot pin.

## 4. Preview and comparison

Read on demand. Use windows of 64 KiB of text or 4 KiB of hex, with
offsets and explicit continuation. Show file length, kind, saved time,
modification time and accessible mode. Treat NUL or invalid UTF-8 as
binary, carrying incomplete UTF-8 across chunk boundaries. Hex includes
offsets and an escaped printable column. Binary comparison shows lengths
and the first differing offset within the scan budget, or inconclusive.

Use unified text diffs with saved as `---` and live as `+++`, three lines
of context, line ranges and final-newline markers. A missing file compares
against an empty side with an explicit absence marker. Use colour for
additions and deletions when supported. Keep `+`, `-` and headers in
monochrome. No colour in pipes, JSON or when `NO_COLOR` is set.

Limit comparison to 1 MiB and 20,000 lines per side, 2 million comparison steps, 2 MiB
of rendered output and an 8 MiB client working budget. Use a linear-space
algorithm with cancellation. Stop at the first bound. Report incomplete,
offer ranged previews and never claim equality from a matching prefix.
A shortened diff never stands in for the full destructive change list.

Escape ESC, C0/C1, DEL, bidi controls and nonprinting characters before
layout, including in file names, labels, prompts, diffs and errors. Only
the renderer emits terminal commands. Render newlines structurally,
expand tabs safely, account for cell widths and clip at character boundaries.
Keep exact values separate from display strings. Never feed display text
back into a path resolver or shell.

## 5. Destinations and conflicts

| Action | Result | Conditions |
|---|---|---|
| Copy | Create a new file or a complete new tree. Leave the live source path alone. | Require absence, including at publication. No undo charge. |
| Restore in place, absent | Create the saved entry at its original path. | Recheck absence. If anything appeared, stop. No implicit overwrite. |
| Replace, present | Make the selected name contain exactly the saved hierarchy, bytes, lengths, holes and empty folders under the safe metadata policy. | Show every live-only path and every overwrite. Require a complete plan, confirmed undo and publication as one change. |
| Merge | Add saved-only entries and recurse into common directories. Keep **all** live-only entries, irrespective of time. | Two directories are required. Preserve retained objects and their metadata. Protect the pre-merge tree, including for an additions-only merge. |

**Names.** Use the saved time in UTC, in `YYYY-MM-DD HH-MM` form.
With no valid time use `snapshot NUMBER`. Insert ` (restored TIME)`
before a regular file's last non-leading, non-trailing dot and extension.
Treat `.profile` and folder names as whole names. On collision propose
`notes (restored TIME) 2.txt`, then 3 and so on, up to 1000 candidates.
Check actual component and path byte limits. Never truncate the original
name silently. Offer an explicit fresh `--to PATH` on exhaustion.
Probe while planning and enforce exclusive creation in the transaction.
If a reviewed name is taken in the meantime, report conflict and offer
the next candidate. An explicit destination never gets a suffix.

**Parents.** For a deleted chain show every missing directory, nearest
surviving parent and final target. Offer to recreate only that chain
with caller ownership and private directory permissions. Confirm explicitly
or accept `--yes` with a specific write action. Publish it along with the
result. Failure leaves no new directories. Permit an alternate copy into
an existing directory. Never create through a file, an unresolved mount,
a special node, a saved tree or a newly substituted ancestor.

**Conflicts.** For merge, identical files remain in place. Differing
regular files default to keeping live. Offer “Use saved” per conflict or
for all reviewed conflicts, showing the overwrite list. Do not select by
mtime. Keep the existing directory's mode and ownership. On a type
conflict, merge keeps the live entry and its entire subtree and reports
the skipped saved branch. Exact replacement shows the full effect of
a type change, including descendants lost to a file. Require separate
acknowledgement of removals. A complete no-op returns unchanged without
writing an undo point. Never silently omit a failed child.

**Ordinary authority.** Use scoped directory connections, normal namespace
and sticky-directory rules, current search and write on affected parents,
read and write for replaced files, and full traversal and removal rights
for displaced trees. No `privd`, admin fallback, caller-supplied UID,
raw disk or service override. Reject volume roots, sealed destinations,
service data, pending home operations and writes outside the caller's
view. Resolve both ends independently. Allow `--to` on writable Kura
file volumes in the same pool, with both bindings proved to the server.
Refuse ambiguous aliases and a copy into the source subtree. Unsupported
filesystems get a clear error before any write.

**Metadata.** Create under ordinary caller UID and group rules. Default
new files to private, non-executable mode and new directories to private
searchable mode, subject to normal creation restrictions. Preserve saved
mtime where authorised. Never import historical owners, groups, privilege
bits, elevated capabilities or executable trust. Do not widen existing
access on replacement. Show metadata differences. A fully authorised
undo of the caller's own data can restore ordinary modes and mtimes by
the same rules as explicit owner changes. Never fabricate inode identity,
generation or ctime. The immutable undo point retains the actual originals.

## 6. Guaranteed undo

Reuse a durable **manual snapshot of the
destination home** immediately before a destructive operation. Restoring
one subtree from it only changes that subtree. A home-wide retained cut
can also hold unrelated blocks after later writes. Disclose that scope,
the initial charge and the potential for future growth before confirmation.
This choice uses the existing retention, inspection and space rules.

- Permit destructive publication only when the caller can already save
  that destination volume without elevation, currently their own home.
  Prove the same stamped `/home` management authority required by `snap`.
  A scoped file handle alone cannot authorise saving a whole volume.
  Require a complete readable pre-image and ordinary authority to recreate
  the displaced data and ordinary metadata. If another owner, group, mode,
  unreadable descendant or other restriction prevents safe recovery, block
  that plan and offer a copy. Never create snapshots of someone else's
  home on their behalf. No hidden elevation for shared volumes.
- Drain the serving writer's accepted edits, including pending group
  writes. One protected interval connects that exact live state, the
  durable save and publication. A periodic snapshot, a cached preview and
  an application buffer yet to reach Kura cannot serve as this pre-image.
- Give the point a collision-checked `before-restore-…` label derived
  from the operation ID. Protect it against removal until the outcome is
  settled. Show its number, GUID, time and manual charge in the result,
  `kura snap --list` and the recovery browser. After restart it remains
  manual until explicitly removed under normal authorised snapshot removal
  rules. No expiry, automatic trim or implicit deletion on logout, a
  successful undo or receipt eviction. Normal home removal rules apply.
- To undo, select that point at the same path or use
  `kura restore PATH --from ID --replace` and review the current changes.
  Apply the same pre-image rule again. Copy out individual children if
  preferred. Reading and writing still require authority, intact media
  and space at the time of recovery. The guarantee is the exact durable
  pre-image, including unsnapshotted bytes and metadata, until explicit
  removal. It cannot grant permissions after revocation.
- Project the complete after-state against Stage 5 live, chargeable and
  automatic sets. Count manual catalogue overhead, duplicate metadata,
  fresh data, pending releases, work, receipt and peak scratch demand.
  Never count a deferred free as available, charge shared storage twice,
  spend a system reserve, weaken the rewind window to fit, or trim other
  history to satisfy quota. Reject insufficient quota, a full catalogue,
  inadequate pool space or missing proof before publication. Offer a copy
  with its own admission check. Never proceed without undo.

## 7. One publication

[Document publication](../../../crates/sumi-proto/src/dir/publish.rs)
limits each file image to 96 KiB. [Rename](../../../crates/sumi-kurafs/src/dir.rs)
refuses a non-empty directory destination and cross-kind replacement.
[Clone staging](../../../crates/sumi-kurafs/src/clone.rs) handles a live
file. None provides a recursive transaction over an immutable source.
Keep those public operations intact. Add a dedicated server-side recovery
operation with the following invariants.

1. **Plan without mutation.** From pinned input and current scoped roots
   build a complete deterministic change set. Include canonical components,
   missing entries, both identities, object and data generations, kinds,
   modes, owners, times, lengths, full directory membership, metadata
   policy, user choices and costs. Bind all affected ancestors and every
   descendant, including kept entries. Hash a versioned, length-delimited
   encoding in stable name order. Track a monotone in-memory mutation
   epoch for edits between commits. A commit number alone misses dirty
   changes. A watch or comparison of timestamps alone is insufficient.
2. **Confirm a particular plan.** Page the exact consequences, including
   every removal, before confirmation. Keep a short-lived, one-use token
   bound to the authenticated session, both views, source pin, plan
   digest and options. No user lock. On consumption exclude conflicting
   writers, including open handles, ordinary batch commits, trim, detach,
   snapshot changes and background jobs. Revalidate authority, identities,
   absence, namespace bindings, current contents, costs and the complete
   plan before starting. Abort on change and require a new review. Preserve
   unrelated work. Never publish from a stale fork. Use a digest of
   stable plan inputs for `--expect`, separate from the expiring session
   token and the operation ID. Neither a hash nor an ID grants access.
3. **Admit both commits.** Synchronise prior accepted writes. Use the
   existing [trial](../../../crates/sumi-kurafs/src/pool/projection.rs)
   as the starting point for an isolated, side-effect-free simulation
   including both generations and worst-case transient allocations.
   Reserve enough for the complete operation, cancellation and records.
   Generate a fresh principal-bound operation ID before submitting. Bind
   it to a digest of the request. With no change stop here.
4. **Save first, when required.** Snapshot creation captures the final
   volume root of its own commit. Commit the old root as a manual point
   **before** editing the destination. Include a prepared receipt naming
   the operation, digest and undo GUID in the same durable publication.
   Prevent explicit removal while the writer is active. No destination
   changes before that barrier. Reopen the undo point through a pinned
   reader, verify the displaced tree and checksum its data, including
   the final unsnapshotted edits. Refuse publication on any mismatch
   or unreadable extent. Recheck the plan under the same exclusion,
   accounting for the expected catalogue change. If a later
   failure leaves only the save, report the retained point and charge.
5. **Build privately.** Use an isolated copy-on-write transaction based on
   the latest durable generation. Stream verified saved extents in bounded
   chunks into **fresh allocations** and preserve sparse holes and inline
   data. Never resurrect a snapshot-only block by copying its pointer.
   That would introduce gaps in block lifetimes. Apply changes to the
   private volume tree, preserving untouched objects, using fresh object
   IDs for restored entries, retiring displaced objects by normal lifetime
   rules and adjusting parents, links, sharing, owners and charges. Never
   attach staging names. Only the private transaction may allocate or
   publish a pool generation during this interval. A working tree can
   spill only to reserved new blocks unreachable from every selectable
   root. On abort discard the fork and release reservations only after
   outstanding I/O settles. No normal group commit, retry through
   `with_room` or partial live unlink may occur inside this transaction.
6. **Publish once.** Commit the candidate trees, allocator state, retirement
   work, accounting and final receipt in one normal root publication.
   Honour the tree flush, slot retry and durability rules. Install the new
   view only after durability. Readers see old or new. Existing handles to
   displaced objects cannot write the replacements. Invalidate affected
   scans, emit authorised watch events or explicit overflow after the
   switch and require rescan. Do not expose staging, names in public logs
   or success before the durable result. Release pins and reservations.

**Bound the writer.** One recovery publication per pool. Propose a
maximum of 256 entries and 16 extents per traversal step, 64 KiB per
transfer and 8 MiB of private dirty state. Bound total manifest storage,
metadata, outstanding I/O, writer exclusion time and per-UID resources
by measured limits before enabling writes. Schedule bounded steps inside
the service, continue unrelated reads and return busy for conflicting
writers. No client round trip during exclusion. Refuse an over-budget
operation before changing the destination. If ordinary large files or
representative folders cannot pass the M.4 and M.5 gates, revise the
design before enabling writes. Never split the visible result into
multiple publications. A persistent staging scheme would need a separate
layout, reachability and restart proof.

### Restart and lost replies

| Last provable state | Live result after reopen | Required action |
|---|---|---|
| Before the save or a copy's final slot | Original destination, including absence | Discard unpublished work. No success. |
| Prepared only | Original destination plus manual undo point | Report saved only. Retain the point and release the temporary exclusion. Never resume the requested overwrite automatically. |
| Complete, including a lost reply | Whole new destination and any required undo point | Return the original result, commit, chosen name and undo ID. Do not copy or charge twice. |
| Ambiguous slot, flush failure or damaged proof | Outcome unknown until authoritative reopen | Fence further mutation under the existing failure rules. Never announce rollback or automatically resubmit. |

The old result includes the writer's durable prefix. A crash before
synchronisation retains the usual group commit contract. A new destructive
result **always** implies its exact old image survived. For a copy or
new entry the only visible transition is absence to complete presence.

Extend [management receipts](../../../crates/sumi-kurafs/src/snapshot/journal.rs)
with a bounded recovery record. Version the on-disk encoding and document
its feature fence before writing it. Include a principal and request
binding, phase, undo identity if any, exact resolved destination and
outcome. Keep this bounded record private to the service. Require the
original principal, source path binding and current destination authority
before showing the result, even after expiry of the source snapshot.
Never emit private names in public diagnostics. Reject a reused ID with
a different caller or request.
On restart only a fully validated root decides prepared versus complete.
Keep the latest 512 settled outcomes, never evict active work. An expired
or unknown ID requires inspection and a new explicit decision. It cannot
be admitted as a fresh retry. Receipt expiry never removes undo.

## 8. Shared API and service boundary

`user-std/sumi-recovery` is a host-testable Rust library in
the ordinary `sumi-std` workspace. Keep policy, typed results, comparison
and request validation independent of the terminal. Files 10.6 consumes
the same library. Only `kurafsd` and the engine decide what is allowed.

| Library operation | Contract |
|---|---|
| `history(path, cursor) → HistoryPage` | Live state, visible saved rows, grouped members, revision and opaque continuation. |
| `select(path, id) → Selection` | An owned, read-only view with the exact point pinned. Close releases it. |
| `children(selection, cursor)` and `read(selection, range)` | Bounded saved listings and bytes through the historical view. Preserve identity on descent. |
| `compare(selection, live, mode, cursor)` | Typed file hunks, binary summary or mode-specific tree effects. Report completeness and revision. |
| `plan(selection, destination, policy) → Plan` | Ordered effects, missing parents, conflicts, resource demand, undo eligibility, digest and expiring token. No mutation. |
| `commit(plan, decision) → Outcome` | Consume the exact plan once. Return unchanged, created, replaced, merged, saved only or indeterminate with operation ID. |
| `result(operation, path)` and `cancel(session)` | Authenticated lookup and cancellation. Never translate uncertainty into success or retry. |

Extend `sumi-proto::kura` using checked, versioned records and separate
ordinals for new messages. Bound pages by the transport maximum, validate
lengths, flags, status, txid and unexpected handles before use. Bind the
source and optional destination via their actual scoped connections and
a short-lived server pairing token, with the same principal, process,
namespace and session. Never resolve a raw absolute client string against
a more powerful server namespace. An approval or plan token is unusable
after disconnect, restart, expiry or change of identity. The history
extensions and observer calls are read-only. Server checks are mandatory
even if a client skips the browser or fabricates a decision.

## 9. Command and scripting contract

```text
kura restore PATH
kura restore PATH --list [--json]
kura restore PATH --from ID (--preview | --diff) [--json]
kura restore PATH --from ID --copy [--to PATH] [--yes] [--json]
kura restore PATH --from ID (--replace | --merge) [--expect HASH] [--yes] [--json]
kura restore PATH --result OP [--json]
```

- Only a bare path with foreground terminal input and output starts the
  browser. Bare paths in pipelines, a missing selector or action, multiple
  modes, unknown or repeated flags and foreign subcommand options are
  usage errors. `--json` suppresses prompts and terminal control. Support
  `--` before a path starting with a dash. Validate everything before IPC.
- Listing, preview, diff and result never write. `--from` requires an
  exact GUID from a visible member, never “latest”. In script output
  explicitly expand grouped member IDs. For folders `--preview` lists
  saved children and `--diff` reports exact replacement effects with
  full paths and the default merge disposition alongside each difference.
  No implicit write from inspection or on end of input.
- `--copy` explicitly authorises exclusive creation. `--to` names the
  exact new path and is valid only for copy. `--replace` targets the
  original name and `--merge` targets an existing folder. In a terminal,
  show and confirm the plan unless `--yes` was supplied. Require `--yes`
  for unattended replacement, merge or missing parent creation. Never
  read consent from a pipe. Unattended merge keeps live on conflicts
  and reports every skip. `--yes` cannot bypass authority, the pre-image,
  stale-plan checks or any other refusal.
- A script's `--yes` approves the specified policy against the state
  observed in that invocation. Rebuild and revalidate the plan within
  it. A prior `--diff` is informational. Use optional `--expect HASH`
  on replace and merge for scripts that need to bind to the exact
  comparison from `--diff --json`. Return a hash for each applicable
  mode only for complete authorised plans. Reject any mismatch.
- Propose `--result OP` to recover after a lost reply. Give the CLI the
  operation ID before submitting. Make it available on the confirmation
  screen or as an escaped diagnostic on stderr for writes. Return it in
  the final result. Restore receipts require the original principal and
  matching target. Never automatically repeat a mutating command.

### Example session without a browser

Choose `ID` from a visible version in the list. The last command requires
an explicit review of the diff and the corresponding `HASH` in this example.

```sh
kura restore ./notes.txt --list --json
kura restore ./notes.txt --from "$ID" --preview
kura restore ./notes.txt --from "$ID" --copy --to ./recovered.txt
kura restore ./notes.txt --from "$ID" --diff --json
kura restore ./notes.txt --from "$ID" --replace --expect "$HASH" --yes --json
```

### Machine output

Use a versioned JSON object per line, without styling. Every record has
`schema` (`kura.restore.v1`) and `type`. Emit a terminal `end` or `error`
record. A missing terminator means incomplete output. Use UTF-8 JSON with
control escapes, decimal strings for 64-bit quantities, UTC nanoseconds
or null when unknown, lowercase hex IDs and explicit booleans. Keep
human diagnostics off stdout. Preserve path values separately from their
escaped presentation.

| Type | Required content |
|---|---|
| `current` | Path, state, kind and available size and mtime. Denied data stays absent. |
| `version` | Full ID, number, saved time, label, kind, size or null, group ID. One record per visible member. |
| `entry`, `text`, `hex`, `hunk` | Relative name or byte offset, data, direction and continuation where applicable. Never raw binary. |
| `effect` | Relative path, replace action, merge action, conflict and reason. |
| `outcome` | Operation ID if submitted, state, chosen destination, commit, undo ID, changes and skips. |
| `end`, `error` | Completeness, optional comparison hashes, stable error code on failure and operation ID if issued. |

The exit codes are 0 for completed requests including an empty list or a
diff with changes, 2 for usage or missing consent, 3 for unavailable
history or denied access without distinguishing hidden points, 4 for
conflict, stale or busy, 5 for quota, space or undo refusal, 6 for an
incomplete comparison or unsupported operation, 7 for damage or I/O,
8 for indeterminate outcome and 130 for confirmed cancellation. Distinguish
`saved_only` from a successful restore and include the underlying failure.
A bounded preview with a continuation is valid. An incomplete diff is
never a clean comparison.

## 10. Implemented boundaries and review

The approved decisions above govern the implementation. These are the
concrete limits and refinements from M.2–M.7.

- The CLI and reusable `sumi-recovery` library use `BROWSE` (0x1125) and
  `TRANSACT` (0x1126) on a live directory channel. The existing `VERSIONS`
  and `.versions` interfaces remain available. History returns an explicit
  member per step, including saves equal to live. The terminal fetches at
  most eight members at a time near the end. Order follows cuts, independent
  of label timestamps. `NAVIGATE` shows readable saved children. Strict
  `LIST`, comparisons and recursive actions require the entire selected
  tree to be accessible. Reads are synchronous and pinned, with no pending
  preview reply that could be installed after a different selection.
- One active pin per connection, eight per UID and 64 per service. Five
  idle minutes release the pin. Pairings and pending approvals last two
  minutes at most. A failed selection invalidates the old choice. Approval
  also expires after 512 commits. A group sync within that interval
  permits execution only if all reviewed identities and decisions still
  match, including the proposed next undo number.
- The undo publication includes accepted dirty writes. Before proceeding,
  open the newly published pool through a **fresh read-only reader**.
  Check the selected generation, prepared receipt and undo GUID. Recompute
  the displaced tree digest from its saved metadata and bytes. A transient
  failure here leaves the original destination and may leave the manual
  point. Never use the writer's cached copy as durability evidence.
- The service owns one writer. A scoped worker builds the plan or handles
  publication. During it the server services ordinary reads on a frozen
  view of the accepted state with repairs disabled. No writer, new saved
  handles, maintenance or management operations enter during this window.
  Such requests can return busy. Close remains live. The service joins
  before returning a result or stopping. Successful publication ends
  directory watches on that volume, requiring clients to register again.
- Each service inventory is limited to 2 MiB. A transaction has at most
  4,096 create/remove actions, 8 MiB of **copied payload** and 16 MiB
  of displaced file lengths. These limits are distinct from the service's
  total heap. Dry-run allocation and normal quota accounting must admit
  both commits. No partial staging is visible. The server may reject a
  smaller tree due to metadata, path, comparison, quota or reserve costs.
  A browser review shows logical data bytes and the initial manual charge.
  A whole-home cut can retain more blocks as other files change.
- New objects have the ordinary caller's identity and private modes
  (0600 or 0700), including recovery from an undo point. Saved metadata
  remains available on that point. A restore receipt proves the operation's
  outcome at its tree generation. Explicit removal or a later authorised
  purge can invalidate the saved GUID. A receipt never pins the content,
  grants ownership, or guarantees that a name still exists.

See the [disk layout](2026-12-15-sumi-kura-stage5-layout.md),
[operator guide](../../kura.md) and
[qualification record](../plans/2026-12-15-sumi-kura-stage5-m-restore-plan.md#acceptance-criteria).
