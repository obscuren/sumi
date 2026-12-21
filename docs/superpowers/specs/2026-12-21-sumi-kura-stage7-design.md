# KuraFS Stage 7 · Recovering a Sumi installation

21 December 2026 · Phase 8 · **Implementation in progress**

Baseline `edc6564aa61ed8585ee3a76169a79f403cda7ddb` on `main`

When Sumi cannot start, the operator should be able to inspect the failure,
save readable work to another disk, recover the system and return to normal
login. A failed operation must leave enough evidence to distinguish what
finished, what did not start and what remains uncertain.

The [owner decisions](#owner-decisions) include the password policy in
D29 and the reduced scope in D30–D35. The mechanisms
below and in [recovery authority](2026-12-21-sumi-kura-stage7-authority.md)
remain proposals until their individual checks and reviews. After D24
the owner requested [implementation](../plans/2026-12-21-sumi-kura-stage7-plan.md)
in a dedicated worktree. All [qualification results](../plans/2026-12-21-sumi-kura-stage7-qualification.md)
for this stage are pending.

## What exists

Stages 1–4 put a checksummed, copy-on-write pool behind `kurafsd`, including
homes, private service storage and the sealed system. Stage 5 made it
possible to [restore an item or a tree](../../kura.md#recover-an-item-or-a-tree)
from a snapshot. That remains the first choice for a lost file.

Stage 6 merged at `4c4dfb3d` through 6K-6a. It added integrity checks,
scrub, repair, quarantine, trial selection, installation records, first
administrator setup and an independent text console on the console image.
At that handoff the [export engine](../../../crates/sumi-kurafs-serve/src/export.rs)
could copy and verify files. The [rescue protocol](../../../crates/sumi-proto/src/kura/rescue/export.rs)
stopped at inspecting, admitting, planning and ending a job. The
[rewind engine](../../../crates/sumi-kurafs/src/pool/rewind.rs) could preview
and confirm a target. The menu gained export in 7C and rewind in 7D.
Stage 7E uses the trusted media manifest and boot pin for a preserving
reinstall. [Development checks](../plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7e-preserving-reinstall)
cover that path separately from a new installation. Stage 7F adds
[blank installation and console setup](../plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7f-blank-installation-and-setup).
The same trusted media can supply a new system. The unmounted path
never accepts an existing pool as a target.

The merge had no final guest suite. [S3](../plans/2026-12-21-sumi-s2-baseline.md#s3-follow-up)
subsequently covered the seven reported host failures in nine focused cases
(`327e27e4`). This did not change ordinary storage retention.

### Scope and precedence

Follow the [Stage 7 handoff](../plans/2026-12-17-sumi-kura-stage6-plan.md#moved-to-stage-7)
and [current roadmap](../plans/2026-12-15-sumi-kura-desktop-roadmap.md#order-after-stage-4).
Older plans call storage Phase 10. The [original Stage 7](2026-12-11-sumi-phase10-kurafs-design.md#19-stages-decided-after-the-builder-check-phase-10-closes-after-stage-6)
also included work now scheduled later. Leave the online updater, guest
writes to the EFI system partition (ESP), general second pools, `/disks`,
adoption, send, mirrors, encryption, serial rescue and the graphical
installer out of this stage. The second disk has a recovery role only.

Keep the [integrity design](2026-12-17-sumi-kura-stage6-design.md),
[format](2026-12-17-sumi-kura-stage6-format.md),
[recovery contract](2026-12-17-sumi-kura-stage6-recovery.md),
[purge interlock](2026-12-15-sumi-kura-purge-recovery.md#interlock-and-sequence)
and [invariants](../../invariants.md#16-kura-phase-10) except for the explicit
changes below. Existing invariants describe the running system. Review
each amendment before enabling the corresponding behavior and update its
evidence with that increment.

## Owner decisions

The identifiers in the middle column refer to the
[Stage 6 question record](../plans/2026-12-20-kurafs-open-questions.md)
or the originating contract. They distinguish these decisions from earlier
Q numbers. Where a decision changes an old default, the new rule is the
Stage 7 target. D29 records the choice of Option B. The table incorporates
it in D01, D15, D19 and D25 and retires D27. The earlier questions 29–31
about separate identities, account changes and audit access no longer
apply. D26 still governs rewind. D30–D35 record the approved scope reductions for 7C–7H and take precedence over the earlier handoff.

| ID | Origin | Agreed outcome |
|---|---|---|
| D01 | A2, D29 | Show public state and allow a read-only integrity check without authentication. Return only progress and a verdict. Require a current administrator's password for detailed reports, the retained-root list and each rewind preview. |
| D02 | A5 | Permit public export and authenticated export of selected private files. Exclude service storage. |
| D03 | A1, A1b | Give only `kurafsd` an exclusive write session for one authorized source action. Recheck identity and guards, require the preview-specific typed confirmation for rewind and return to read-only access. |
| D04 | A4, B14 | Both graphical and console images on both architectures enter the same independent text recovery console on Shift or qualifying failures. |
| D05 | A6 | Confirm the exact export disk before any write, explaining possible Kura destination cleanup. Show the plan and ask again before copying. |
| D06 | A8 | Resume only an exact match, independently rechecking each completed copy. Otherwise start fresh. Offer a fresh export even on a match. |
| D07 | A7, A9 | A dirty FAT32 disk with agreeing allocation tables permits a read-only check of an earlier export or Cancel. Require a clean disk to write. Refuse disagreeing tables. |
| D08 | Private export | Require an explicit privacy acknowledgement on the plan screen for each private FAT32 export. |
| D09 | A10 | Keep ordinary retention and explain space blocked by retained history. Extra early release across block kinds stays exclusive to export destinations. |
| D10 | A11 | Keep the shared bounded pause of background publication for every approval tied to a revision, including reads. |
| D11 | K-I2, K-I4 | Deliver already-known alerts promptly where no disk change is necessary. Preserve privacy and keep scans paused. |
| D12 | A3 | Accept up to five extra seconds for the optional export device at rescue startup. |
| D13 | A12 | Default new persistent `kura-image --run` disks to first administrator setup in Sumi. Explicit development seeding and automatic disposable test seeding remain. Leave existing disks alone. |
| D14 | A13 | Retain **1–256 bytes** for both first administrator setup and `passwd`. Existing passwords continue to work. |
| D15 | Recovery proof, D29 | Authenticate with existing Sumi passwords. If the current account record is unreadable or unverifiable, keep restricted actions locked. Preserve public recovery. |
| D16 | A14 | Include Sumi Edit on new interactive desktop disks on both architectures, including `--run` and first-boot desktop installations. Leave tests and console-only disks minimal. Respect removals. |
| D17 | 6M-4 | With a bootable previous system, try the verified replacement once. Keep the existing default until explicit Keep. Explain this at login. |
| D18 | 6M-5 | Revised by D33. Install only on a verified blank disk with typed target confirmation. |
| D19 | Private recovery, D29 | Require the current owner's password for private selection and export. Administrator authority alone grants no access to another person's files. |
| D20 | Part B | Carry forward consistent provisional choices. Surface material conflicts in the design. |
| D21 | R01, 6J-1 | Provide explicit recovery launch without host refresh, entering rescue directly. Keep ordinary Shift entry and test it separately. |
| D22 | Guest hold | During implementation, short targeted x86_64 and AArch64 QEMU checks on the development Mac are authorized with disposable disks and synthetic accounts. Full suites and long runs remain held. |
| D23 | 6N | Prepare preflight checks, individually runnable cases, restartable batches and a single-revision report for the separate test machine. Execution needs separate approval. |
| D24 | Review | Write the design, decisions, acceptance criteria and plan in the repository. Pause for owner review before coding. |
| D25 | Storage, D29 | Use the existing installation and account records on both new and existing pools. Password verification needs no format change or additional persistent identity store. |
| D26 | Rewind and accounts | Offer export first. Block rewind unless current account identities and credentials can be preserved and proven current. |
| D27 | Superseded by D29 | Retired. There is no separate recovery credential to replace, revoke or audit. |
| D28 | Local power | In recovery only, require local confirmation for restart or shutdown even when no accounts can be read. Leave ordinary authorization and disk permissions unchanged. |
| D29 | Option B | Public recovery needs no password. Verify the current administrator's password for privileged system operations and the owner's password for private files. Drop installation and personal recovery codes from Stage 7. Revisit them only with disk encryption. |
| D30 | 7C | Export through the recovery menu. Defer `kura copy-out`. Confirm the destination, then the plan. Keep progress records only on the destination. |
| D31 | 7D | Require byte-identical settled account files and unchanged home bindings and ownership for rewind. No credential migration. Validate one supported data compatibility version against stored data. |
| D32 | 7E | Require media pinned to this build. Use a single trial and explicit Keep even when a valid default record points at a broken system. Return to recovery if no system can start. |
| D33 | 7F | Defer erasing existing installations, installing alongside other partitions and standalone formatting to the dedicated installer. Keep blank installation, preserving reinstall, first boot and Edit. |
| D34 | 7G | Keep retention and scheduling. Test known alerts during holds. Correct demonstrated gaps and report only attributable space pressure. |
| D35 | 7H | Extend the existing xtask runner with a manual case list, per-case evidence, matching-input restart and a summary. Keep qualification thresholds and holds. |

The old A15 question was already resolved by
[Stage 4 R83–R85](../plans/2026-12-14-sumi-phase10-stage4-system-on-kura.md)
and K10. [Configuration enforcement](../../../crates/sumi-config/src/lib.rs)
reserves raw disks to `kurafsd` in images with that service. Keep the
isolated test-image exception and the rescue-only optional second disk.

## Entering recovery

Consider a graphical machine whose system volume no longer starts. An
explicit recovery launch must let the operator preserve the original disk
even when the host has a newer build waiting to refresh it.

| Entry | Host before boot | Guest before inspection |
|---|---|---|
| Explicit recovery | Lock and attach the selected disk as found. Skip create, sync, refresh, replay and replacement, including on error. | A boot-module instruction selects rescue before starting a normal storage writer. Missing storage still reaches the console. |
| Ordinary launch with Shift | The existing guarded `sys` refresh can run before QEMU sees a key. Never refresh an unsafe source or an undecided trial. | Honor the existing Shift window before writable open or replay. No guest writes through inspection. |
| Automatic fallback | Ordinary launch rules apply. | A normal writer may have run. Tear down the normal stage, drain requests and prove exclusive read-only admission. If uncertain, require a clean recovery restart. |

Use the same boot-resident programs for graphical and console profiles.
Hand the display and keyboard to console 1 without relying on a working
desktop, network, installed program or normal login service. Preserve
K-R3's ordinary degraded and read-only boot warnings. Missing storage,
stopped pools, invalid second stage and exhausted account startup reach
recovery. Explain missing, uncertain and unsupported media separately.
Retain the stricter result if two reports disagree. A stopped pool permits
bounded device diagnostics only. A safely readable but structurally
uncertain pool permits verified reads only.

The menu starts with the cause, access and public diagnosis. Leave unsafe
actions visible with a reason. Require permission before showing details.
Run menu and shell operations through the same service checks. Never grant
the shell raw storage, execution from the pool or a privileged identity.
End the session by revoking its handles and rebooting. Include rescan,
restart and shutdown in the journey. A rescan discards prior approvals.

### Passwords in recovery

If installed programs cannot start but the current account record is
intact, verify an existing password from the boot environment. Use the
same account rules and attempt limits as during ordinary operation.
Bind each successful authentication to one request on the current
read-only mount. The console keeps its unprivileged identity.

If the account record cannot be verified, keep the console available.
On a safely readable source the operator can still browse public files,
inspect basic health and run **Check for damage** (`kura check`). Public
export in 7C follows the same rule. The scan never repairs. It may report
progress until completion, then whether it found damage. Omit counts, paths, commit
numbers and ownership. Cancellation or an incomplete scan cannot
establish a clean result. The ordinary online maintenance policy stays
in force outside recovery.

Neither the public account copies nor a record from an older snapshot
can authorize access. Lock detailed diagnosis, retained-root lists and
previews, private export, privileged repairs, trial changes, rewind and
preserving reinstall until the required password
can be verified. Keep local confirmation for rescan and D28 power
controls. These limits apply to Sumi's recovery tools. The disk remains
unencrypted.

## One action at a time

The [authority design](2026-12-21-sumi-kura-stage7-authority.md) defines
who may request an action. A typed target confirms intent. It cannot
establish identity or turn a stopped pool into an eligible one.

| Transition | Required evidence | Failure outcome |
|---|---|---|
| Inspect → propose | Read-only admission, both purge guards, valid installation state and operation-specific evidence. | Explain the refusal with protected detail withheld. |
| Propose → confirm | Name the operation, source, target, limits and irreversible effects. Show capacity and affected volumes where permitted. Default to Cancel. | Expiry, changed evidence or lost console discards the proposal. |
| Confirm → acquire | `kurafsd` consumes one authorization, stops workers, ends exports, closes tree handles and readers, drains I/O and acquires the sole writer. | No writer if exclusion cannot be proved. Do not retain client tree handles across the transition. |
| Acquire → execute | Check the device, installation generation, current root, target and both guards again on the exclusive device **before a writable engine open can repair or release anything**. | A changed target needs a new inspection and confirmation. No replay by the rescue client. |
| Execute → verify | Run only the authorized action and its documented prerequisite writes. Flush, relinquish the writer, reopen independently read-only and verify durable state. | Stop on a lost reply, failed flush or uncertain publication. Report the last proved step. Never repeat a destructive request automatically. |
| Verify → return | Create new read-only views if safe, otherwise show the recovery reason or require restart. | Old grants, jobs and previews stay invalid. A second interruption follows the same recovery rules. |

This amends K-R2 for the named operations only. The confirmation must
cover any compulsory writable-open effects, including stale-copy repair
and due releases. If they cannot be bounded and justified for the action,
use a narrower engine path or refuse. An active purge belongs to its
existing maintenance owner. Never clear a quarantine or discard a blind
slot to get past a refusal. A blank installation target uses the separate
eligibility proof below. Export keeps the **source** read-only throughout.

## Saving files before recovery

1. Inspect the second device without write rights. Reject source aliases,
   overlapping ranges, installation media, unrecognized pools and ambiguous
   identity. Recheck device identity and media generation at admission
   and before each write phase. Driver invariant D17 covers only changes
   the driver observes. Do not promise detection of arbitrary backing-store
   swaps.
2. Show the exact destination, format, capacity and effects. First consent
   permits one session. Opening a Kura export pool may finish work left by
   a previous session on **that disk**. Say this before consent. Cancelling
   the later plan cannot undo that cleanup. A FAT32 check takes no writer.
3. Pin the current read-only root. Check every ancestor against the
   requested access, including those above the chosen folder. Limit
   private selection to the authenticated owner's home and selected
   subtree. Verify the owner's password for private access, and check
   ownership and permissions at the pinned root. Reject symlinks
   as traversal routes. Report skips without disclosing inaccessible names.
4. Present planned copies, retained copies, collisions, renamed paths,
   unreadable ranges, insufficient space, format limits and privacy effects.
   Never overwrite unrelated files. Preserve representable Kura attributes.
   On Kura create new directories and the record folder with mode 0700,
   records with 0600. Use the verified home owner and group for a private
   job and the recovery account for a public job.
   FAT32 loses ownership and modes, has limited time fidelity and a maximum
   file size of 4 GiB minus one byte. Never silently split or truncate.
   This is the second and last confirmation screen. For private FAT32,
   explain that anyone with the disk may read the files. Require a separate
   affirmative acknowledgement here before enabling Copy. Default to Cancel.
5. Use Run, Poll and Cancel on the menu's owning connection. Use a second read-only source view pinned to the same
   root and bound worker memory. Report progress and per-file outcomes.
   Stop taking new work on cancellation or disconnect. Finish only the
   minimum safe close of work already staged while authority remains valid.
   Stop writes immediately on detected media change or destination damage.
6. Preserve K-E1–K-E4. Stage under incomplete names, verify bytes, flush
   the completion record before final publication, then flush and verify
   the published result. Continue independent files after local source
   damage. Only explicit best effort may produce a distinct `.partial`
   with its `.damage.txt` map. Preserve offsets and distinguish missing
   bytes from sparse holes. Neither artifact counts as a complete file.
   Report verified, partial, skipped, refused and unfinished items
   separately on the menu. Never turn a cancelled job or an uncertain
   final flush into a success report.

### Resume after an interruption

The Stage 6 [job identity](../../../crates/sumi-kurafs-serve/src/export.rs)
used a pool UUID and commit number, a directory and a target path.
After a rewind a new commit can repeat the number with different bytes.
For example, an export of commit 42 followed by a rewind to 40 and two
more commits must not skip the new version of a file at 42.

Version the job and completion records together. Bind the full `RootId`
(commit and slot digest), pool and installation, source objects, exact
selection and options, authorization scope, destination volume identity
and target. Use a fresh attempt identifier when the operator chooses a new
export. Reauthorize and readmit on every run. Compare stable identities
across boots and the live device generation within a session. Treat old or
ambiguous records as unproven. Start a fresh export on mismatch without
touching earlier files. Store durable progress solely in completion
records on the destination. Do not maintain a second export history.

The normal choice uses a repeatable version 2 identity. **Fresh** is a
one-off copy in its own namespace. A later normal run looks for its
original matching record, never for a one-off copy. If the record cannot
be validated, leave the files in place and use the selected collision
rule. Interrupted staging files may occupy space. An untrusted record
cannot authorize deleting them.

Before skipping a path, validate the prior record against this job and
the current authorized source, then reopen and compare the destination
bytes and required attributes. A destination-supplied digest alone cannot
prove the source. Never credit an interrupted partial pair as complete.
An agreeing dirty FAT32 disk may be checked read-only against an earlier
record. No writing until clean and readmitted.

## Choosing how much to change

| Need | Operation | What remains current |
|---|---|---|
| Recover one document | Existing Stage 5 item restore when online, or export a copy in rescue | Other live files and accounts |
| Test a previous system | One-shot trial of a compatible sealed system | Homes, accounts and ordinary writes during the trial |
| Undo pool-wide changes | Explicit rewind to an eligible retained root | Installation record, quarantine and current account identities and credentials under D26 |
| Replace damaged system files | Preserving reinstall from trusted media | Compatible homes, accounts, service state, snapshots and installed applications |
| Install on a new disk | Verified blank target and typed confirmation | Other disks remain untouched |

### Trial and rewind

Keep the [installation record](2026-12-17-sumi-kura-stage6-format.md#installation-record-6l-1)
and K-L1–K-L3 semantics. Reject systems with incompatible architecture,
pool features, boot requirements, account or service schemas, or an
irreversible migration. The existing [compatibility check](../../../crates/sumi-kurafs/src/pool/compat.rs)
covers architecture, format and feature bits. Extend the trusted manifest
with one explicit compatibility version covering supported system data.
Validate actual account and service data against that version before
mutation. Reject unknown formats. General migrations belong to the updater.

In 7D the [sealed system manifest](../../../crates/sumi-kurafs/src/format/system.rs)
uses version 2 with `data 00000001`. Existing defaults continue to boot.
An older system without the declaration cannot be chosen as a trial.
The [storage reader](../../../crates/sumi-kurafs/src/pool/compat/data.rs)
checks the account record and known desktop service files. Application
documents remain opaque. This changes neither the pool revision nor
its installation layout.

Consume and flush the trial before handoff. Preserve the boot choice on
service restart. A subsequent boot returns to the prior default unless
the operator explicitly keeps the consumed trial. Offer Keep and Discard
in rescue under the same state checks as online. Never infer success from
reaching a login prompt.

Show refused roots with reasons to authorized operators. Preview eligible
roots only. Show affected homes, credential and service changes, lost
snapshots, trial effects and exact counts or **unknown**. Offer export
of current files first. Declining it requires no automatic snapshot.
Before allowing a rewind, prove that the current account identities,
passwords, group memberships and home ownership will survive. Read the
settled `passwd`, `group`, `hashes` and `retired` files at both roots and
require identical bytes. Check the home volume identifiers, account
bindings and owners too. Refuse even a harmless serialization change.
Never transplant newer credentials into an older root. For
example, a target that would bring back a deleted administrator or
restore an old password must be refused. Uncertain evidence also blocks
the operation. Authentication alone cannot override this check.
After export, repeat the preview and confirmation. Bind the exact typed
`REWIND XXXX-XXXX` to the server-held token and revalidate the full
identity under exclusion. Never pass only a commit number across an
unprotected interval into writable `open_at`.

Refuse pre-provisioning or purge-crossing targets and roots missing the
required default. Preserve quarantine. Reconcile trial selection before
invalidating newer slots, keep an existing consumed choice only when the
target retains it, and invalidate discarded maintenance progress. Flush
before reuse. Verify the selected root, remaining history and authorization
state on reopen. A cut must never rearm a trial or first administrator setup.
Keep the head until intermediate roots have been invalidated, flushed
and checked in both rings. For example, 62 and 64 can agree even if
63 granted a temporary administrator membership. A cut during 64 → 62
must never activate 63. After one transition, require rescan or restart.
See [the 7D handoff](../plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7d-action-checks).

### Preserving reinstall and blank installation

Use the [same-build pin and media layout](2026-12-17-sumi-kura-stage6-recovery.md#installation-media)
on the second disk, read-only. Refuse aliases of the target and require
any export session to end before changing the disk's role. Validate the
identity, manifest, every file, architecture, schema compatibility and
space before target writes.
Revalidate while staging. A changed medium aborts the operation. The ESP
remains under host control.

**Preserve.** Verify the current administrator's password before
writing. Stage a separate sealed system and reread it before selection.
Keep the previous selection until publication. Refuse incompatible data,
an unresolved trial or inadequate temporary space. Use the same one-shot
trial whenever the existing default record is valid. Warn before starting
if the old system cannot boot. If the replacement fails or is never kept,
try the old default at the next boot and return to recovery when unusable.
A missing or ambiguous default, an unsafe pool or an inability to arm the
trial blocks the change. Never activate the replacement directly.

**New installation.** Verify the entire intended disk as blank with a
complete successful read before any write. Missing partitions, failed reads
and missing accounts cannot establish blankness. Refuse existing partitions,
ambiguous identity, protected devices and installation media. Show the
exact target, size and effect. Require typed confirmation and recheck
under exclusive admission. An incomplete installation must be recognizable
to every launcher before it can serve, refresh or provision the pool.
Publish a verified bootable system last. A cut returns to recovery. Never
automatically continue or treat a partly written disk as blank. If the
disk no longer qualifies, use a different verified blank disk. Existing
installation erase, mixed-use installation and standalone format are
deferred to the dedicated installer.

**7F implementation.** On a fixed QEMU attachment a new serial
identifies the primary disk for this launch. It supplies no proof of
blankness. Check [the full identity and bytes](../../reference/kurafs/independent-recovery.md#get_id)
again before the first write. Keep both GPT headers absent until
the system and setup files verify. A type-specific GPT guard requires
a complete final protective sector before any current launcher can
admit the installation. [Publication order](../../internals/kurafs/independent-recovery.md#publishing-the-disk)
defines the recovery outcomes. This preserves revision 6 pool data
and the existing unguarded partition layout on older installations.

### First boot and everyday use

K-R6 and K-R7 still forbid account seeds in boot media and setup on an
established pool. Collect and verify the first administrator on the console
only on a freshly initialized writable installation. Reconcile a saved
record before asking again. Avoid duplicate administrators across consoles
and cuts. Setup uses only the ordinary administrator password.
Seed Edit once per new desktop installation, separately
from the account seed. Refresh and preserving reinstall must respect a
removed or customized application.

D09 retains K4's existing pressure and last-resort rules. Explain a
confirmed retention-related refusal without promising when space will be
available. Distinguish rewind points from named snapshots. D10 preserves
K-I2's aggregate 120 seconds per 240 seconds and ordinary foreground
commits. A changed revision still invalidates approval. Under D11 dispatch
known in-memory alerts on the next service turn without advancing a scan,
publishing or persisting acknowledgements. Preserve K-I3/K-I4 audience,
redaction, rate and loss rules. A finding awaiting discovery can still wait.

**7G implementation.** Only a final host sync write can request the
retention explanation. A private replay must satisfy the same reservation
while preserving the newest four roots and named snapshots. The handler
and maintenance loop charge the same budget even during a batch of
requests. A held notice acknowledgement no longer forces an unrelated
commit. See the [worked example](../../internals/kurafs/space-and-alerts.md)
and [development checks](../plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7g-pressure-alerts-and-cleanup).

### Qualification evidence

**7H implementation.** D35 extends the existing host runner and disposable
boot scripts. An explicit selection creates a private batch. A receipt
belongs to that batch, its command, target and log. Resume validates the
selection and recorded inputs before skipping completed cases. An
interrupted case starts again in a new directory. A failed retry leaves
all previous attempts visible. Guest launch observations record step
kinds and independent before and stopped digests. The same-engine check
on a valid pool supplements those digests.

The [evidence map](../plans/2026-12-21-sumi-kura-stage7-evidence.md)
keeps the original acceptance criteria, missing checks and holds.
The simulator, paired analysis and short rehearsals do not authorize
a campaign or supply final qualification results.
