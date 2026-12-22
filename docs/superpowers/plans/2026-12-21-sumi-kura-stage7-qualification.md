# KuraFS Stage 7 qualification addendum

21 December 2026 · **Development checks in progress. Qualification pending.**
The owner settled D01–D35 in the [design](../specs/2026-12-21-sumi-kura-stage7-design.md).
This document defines the evidence to collect under the [plan](2026-12-21-sumi-kura-stage7-plan.md).
The [development runs](#focused-guest-checks) cover individual paths only.

## What counts

Carry forward every case, lane and limit in the [Stage 6 matrix](2026-12-17-sumi-kura-stage6-qualification.md)
I01–I11, R01–R07 and C01–C06. S01 separates the two launch guarantees
in R01 under D21. Keep the original text for comparison. Check the
[storage invariants](../../invariants.md#16-kura-phase-10) and the
[recovery contract](../specs/2026-12-17-sumi-kura-stage6-recovery.md)
against approved amendments. D20 keeps compatible provisional decisions.
Log any material conflict with its source and disposition. After D24 the
owner requested implementation in a separate worktree.

H means a deterministic host check. G requires both x86_64 and AArch64
guests, each driven through the actual boot, keyboard and service paths.
X requires an independent comparison, reader or cross-architecture run.
Record each lane separately. An observation can serve two rows only when
it demonstrates both outcomes on the same candidate.

| Row | Owner decisions | Lanes | Related Stage 6 checks | Subject |
|---|---|---|---|---|
| S01 | D04 D12 D21 D28 | H G | I04 R01 | Recovery entry |
| S02 | D01 D02 D15 D19 D25 D26 D29 | H G | I07 R04 R05 | Recovery authority |
| S03 | D03 D26 D29 D31 | H G X | I04 R02 R03 C02 | Exclusive writes and rewind |
| S04 | D05 D07 D08 D30 | H G X | R04 C02 | Destination and consent |
| S05 | D02 D06 D19 D29 D30 | H G X | R04 C02 | Export and restart |
| S06 | D09 D10 D11 D34 | H G | I07 I08 I11 | Pressure, approvals and warnings |
| S07 | D13 D14 D16 | H G X | R05 C02 | First boot and Sumi Edit |
| S08 | D17 D29 D32 | H G X | R02 R06 C02 | Preserving reinstall |
| S09 | D18 D29 D33 | H G X | R06 C02 | Blank installation |
| S10 | D22 D23 D35 | H G X | C01–C06 | Runner and evidence |

## Additional acceptance cases

**S01 · Recovery entry.** Trace host and guest attempts separately on
console and graphical images. Test pending refresh and replayable maintenance.
On explicit recovery launch bypass refresh, enter rescue directly and
require zero attempted source writes or flushes from host launch through
inspection. With ordinary Shift entry, verify the host's guarded system
refresh independently and require zero guest write or flush attempts through
inspection. In both paths compare source bytes at the relevant boundaries.
Exercise missing storage, broken system, failed accounts and late writer
drain. Reach the independent text console or the required safe restart.
Time the optional export disk wait separately against its five-second bound.
After a rescan require fresh admission. Exercise restart and shutdown from
the console with the installed system absent. Confirm locally. Cancel
and lost input must preserve the session without a power request. Repeat
a power request at ordinary login and require administrator approval.

**S02 · Recovery authority.** D29 retires D27. No credential
replacement or revocation mechanism is required. Test fresh passwords
against the existing account record. Use an administrator and another user with
distinct private files. Exercise the menu, shell and service directly.
Compare source bytes and count attempted writes and flushes on both
architectures. Leave revision 6 pools unchanged.

- **Public access.** Place a world-readable file under a parent
  searchable only by the rescue identity. Exclude it from browsing and
  public export. Run **Check for damage** and `kura check` without a
  password. Test clean and damaged media. Allow only progress, the
  continuation token and a final verdict. Inspect the wire response as
  well as the display for leaked names, counts, commits and identities.
  Refuse a changed token, stamp or connection. Close, cancel and expire
  active checks. No interrupted check can yield a clean verdict.
- **Restricted actions.** Require the current administrator's password
  for detailed status, the retained-root list, a preview and each
  privileged action. Check rate limits and secret cleanup. A wrong
  password, unprivileged user, changed target, expired permission or
  disconnected verifier must release no protected data. Repeat after
  cancellation, rescan, restart and session closure.
- **Unavailable accounts.** Remove or damage the current record and
  test a pending save. Public operations must still work when storage
  permits. Deny every restricted operation. A public account file or
  old snapshot can never substitute for the current record. No setup
  or login bypass may become available.
- **Private copies in 7C.** Require the current owner's password and
  permission to read the selected files. Deny other homes and all
  service storage even to an administrator. Retire a user and recreate
  the name with a different home. The old password and all prior
  permissions must fail for the new home.

**S03 · Exclusive writes and rewind.** Hold a reader open, request trial
keep or discard, then repeat for rewind. Trace closure of old views and
acquisition of one exclusive writer per confirmed action. Deny reuse
for a second action. Revalidate device, guards, authority and
target before mutation. Reject a changed preview even when its commit
number recurs. Verify the current administrator's password. Offer export
first and exercise both choices. Require the preview-specific typed
`REWIND XXXX-XXXX`. Refuse targets across provisioning and purge boundaries.
Block rewind if it could restore an old password or membership, bring
back a deleted administrator, or leave account identities, credentials
or home ownership uncertain. Require four byte-identical settled account files,
unchanged home bindings and ownership, and validated data compatibility. Reopen read-only, then verify the resulting
root, trial state and surviving data independently.
An uncertain result must stop the writer and require fresh admission.

**S04 · Destination and consent.** Before disk confirmation require zero
destination write attempts. Explain any Kura destination cleanup before
asking for confirmation. Permit cleanup only after consent to that disk.
Require separate approval of the plan before copying.
For private FAT32 require a separate acknowledgement on the plan screen.
Confirm that neither selecting Copy alone nor the acknowledgement alone can run it.
Cancel at each prompt and compare actual changes with permitted effects.
Swap the destination and require fresh consent. On dirty FAT32 with agreeing
tables allow cancellation or read-only validation of a prior export. Refuse
disagreeing tables. Verify outcomes with an independent FAT32 reader.

**S05 · Export and restart.** Drive the menu and direct service tests on both
formats. Cancel, disconnect the client and interrupt publication. Compare
completed files with the expected bytes and durable records. Verify partial
files and damage reports separately. Reauthorize and offer verified resume
by default only for the same source root, selection and destination. Vary
each independently, including a reused commit number after rewind. Corrupt
a prior copy and ensure it earns no credit. Choose a fresh export and
verify that existing files survive. Require zero attempted source writes
throughout.

**S06 · Pressure, approvals and warnings.** Repeat the [S3 pressure cases](2026-12-21-sumi-s2-baseline.md#full-pools).
Show when retention blocks allocation after deletion. Keep K4 on ordinary
pools and exercise extra release across block kinds only on export pools.
Chain revision-bound approvals including reads. Measure at most 120 seconds
of hold in any 240 seconds. Check that normal writes can invalidate approval
and background work resumes. During a hold, deliver already-known alerts
that need no disk change before the hold ends. Trace zero alert-induced
writes and preserve K-I4 audiences, redaction and rate limits.

**S07 · First boot and Sumi Edit.** Exercise new `kura-image --run` disks,
explicit development seeding, automatic test seeding and existing disks.
Default to console provisioning on new persistent disks. Test 0, 1, 256
and 257 bytes at setup and password change. Accept lengths 1–256 bytes.
Interrupt account publication and provisioning, then verify exactly one
administrator and login only after durable completion. Inspect the ESP and
boot module for secrets. Verify Edit on new interactive desktop disks,
including first boot, absence on minimal test and console-only images,
and preservation of user removals and replacements.

**S08 · Preserving reinstall.** Require a current administrator's
password. Reject altered media, incompatible account or service schemas,
wrong architecture and insufficient room before writes.
Keep the bootable default while staging a verified sealed replacement.
Boot it once, explain the trial at login and exercise failure, discard and
explicit Keep. Only Keep promotes it. Check fallback and the next boot.
Where the previous system cannot boot but the record is valid, exercise
the same one-shot trial and explicit Keep. Reject direct activation. If neither system is safe, require recovery.
Compare accounts, homes, service content and compatible snapshots against
the expected state, including intentional writes made during the trial.

**S09 · Blank installation.** Verify whole-disk blankness, exact target
confirmation and the installation source separately. Refuse used disks,
mixed layouts, unreadable blocks, changed media and uncertain identities.
Check that refused disks remain byte-identical. Interrupt installation and
check that recovery blocks automatic restart of the operation, setup,
normal boot and host refresh. Reject a torn marker and any partly written
target. Check first boot after successful publication. Existing-disk erase
is outside this stage.

## Focused guest checks

**Earlier development evidence.** The following launch, browsing and
control observations predate D29. They document the named builds and
fixtures. Repeat the affected cases with password verification and
public checks on both targets. No result here qualifies S02.

Use `cargo xtask kura-boot CASE --arch ARCH` with one exact case below
and `x86_64` or `aarch64`. For example, from the worktree root run
`cargo xtask kura-boot graphical-nopool --arch aarch64`. The
[runner](../../../xtask/src/kura_boot.rs) uses test accounts and the
guest’s test lock. It accepts no disk path. It prints a new private
directory under `target/sumi/boots` on x86 or `target/arm-boots` on ARM.
Keep the transcript separately. Every attempt retains its files, even on
failure. Check that QEMU has exited before removing disposable artifacts.
The system fixture is 128 MiB. Export fixtures add 64 MiB. No case here
launches a batch or supplies the S10 campaign runner.

Development runs used TCG and VirtIO on the [7A base](2026-12-21-sumi-kura-stage7-plan.md#development-evidence)
with the working changes. Results in the table apply to both architectures.
Repeat on the final candidate. The original graphical scripts stopped
at the log on both targets and the first combined graphs failed validation.
The corrected check requires a complete handoff and foreground console 1.

| Case | Development observation |
|---|---|
| `graphical-nopool` | Passed. Blank disk, normal service stopped and drained, splash released, no login and one recovery console. |
| `normal-nopool` | Passed. The text profile drained the normal service, reported Blank/NoPool and handed control to console 1. |
| `console-recovery`, `graphical-recovery` | Passed. Explicit entry, no Shift request, read-only pool, matching Asked/Admitted handoff. Source bytes unchanged since before host attachment. |
| `console-shift`, `graphical-shift` | Passed. Hold Shift through the keyboard window. No normal guest writer. Source bytes unchanged since after the ordinary refresh step. |
| `recovery-no-disk` | Passed. Both absent disk paths shared the five-second wait. The subsequent open returned NoDevice at 10.177 s on ARM and 10.226 s on x86. Both reported Unavailable. |
| `graphical-no-disk` | Passed. The required normal service failed to start. Teardown confirmed no device, then rescue reported NoDevice. The console preserved ServiceFailed and the stricter Unavailable access at 16.777 s on ARM and 16.855 s on x86. |
| `normal-badsystem`, `graphical-badsystem` | Passed. A changed byte in the disposable installed service configuration left the installation pin intact. The normal writer drained, the rescue mount was read-only and one console took input. |
| `normal-latedrain`, `graphical-latedrain` | Passed. The same fault with disk writes limited to 128 bytes/s held the final close. The job still held 256 frames and 28,672 kernel bytes with no processes or threads. The service exited with status 5. Init logged the restart instruction. Neither a rescue writer nor a rescue console started during five seconds after lifting the limit. On both graphical targets the display service selected the log. Framebuffer captures five seconds after acknowledgment showed the instruction to restart holding Shift. |
| `normal-noaccounts` | Passed. On an existing installation with the account record removed, the normal service drained before the read-only mount. Both reported AccountsMissing/Admitted. |
| `login-persist` | Passed on repeat. Both second boots recovered the new account, file and time zone. The host checks found clean pools. |
| `normal-firstboot`, `normal-firstboot-cut` | Passed. Created the administrator on console 1. The cut between account publication and the durable mark recovered on restart. |
| `rescue-export` | Passed. A resize from 131072 to 196608 sectors was detected with zero clients open. ARM initially refused the second disk's interrupt. The [slot 8 mapping](../../arm64.md#platform-invariants) fixed discovery. |
| `rescue-export-pool` | Passed. After account loss the rescue service opened the populated pool read-only and probed the 64 MiB second disk. Neither export case copies a file. |

The byte comparison alone cannot detect a refused write or an empty
flush. The guard counts both during each read-only open, including
failed attempts. The host test `the_read_only_disk_refuses_and_counts_every_write`
exercises the guard. On both architectures `console-recovery`, `graphical-recovery`,
`console-shift`, `normal-noaccounts` and `rescue-export-pool` logged
zero attempts during admission. Both damaged-system cases also require
the admission counter. The late-drain cases stop before a rescue open. The host replay
`a_refused_write_fails_every_recovery_boot_even_if_a_retry_succeeds`
checks that a successful retry cannot hide a prior refusal. A second
counter sample now covers the interval through teardown. The
[console checks](#console-controls-and-service-budgets) exercise it.
The Shift repeats on both profiles covered inspection through close. Keep
extended journeys, peak measurements and the remaining failure
injections open for S01.

The ordinary missing-disk script accepts only the two expected `init`
diagnostics at the moment the normal storage service fails to start.
The host test `expected_failure_is_exact_ordered_and_consumed_once`
rejects an early, repeated or altered failure, the wrong service, a
panic and a forbidden diagnostic.

The first `login-persist` runs stopped before a cleanup prompt. Their
generic failure line cannot establish the original preparation status.
The new `privd` classification retains every event and leaves the status
reply unchanged. Both repeat runs observed a busy refusal before the
prompt, a password grant for the existing target, then no eligible
target for the missing one. The script now requires the last two events
in order and still fails on any `privd` failure. This does not measure
the whole shared pause budget or identify why preparation was busy.

The separate host command
`cargo test --locked --offline -p xtask --lib image::tests::desktop_editor_bundles -- --ignored --exact`
passed for both guest toolchains. It compared the manifest, executable
and icon with the system install source and checked the empty scripted
case. Actual provisioning on new interactive disks remains in 7F.

### Public browsing in the guest

The original menu suggested `ls /pool/etc`. In a graphical x86_64 guest,
Fude replied `command not found: ls`. Only installed copies of the file
tools existed. The host test `recovery_shell_has_the_public_browsing_tools`
also found zero copies. Both boot profiles now carry their own `ls`
and `cat`. The console keeps the same privileges and boot-only search
path. Both profiles passed explicit recovery again on each architecture.

For the manual checks, copy the disposable disk, ESP and firmware variables
from each completed `graphical-recovery` run into a new private directory.
Keep the original disk for comparison. Start that copy with the same
firmware, four TCG cores, 512 MiB RAM, VirtIO display and no network.
Use QEMU's monitor to send keys and `screendump` to capture the primary
display. These are Sumi 0.1.0 development images on the 7A base with
7B changes. The table identifies the exact captured builds by SHA-256.

| Guest | Kernel | Boot module |
|---|---|---|
| x86_64 | `77378ed7b6b054195dce571cf52f1641339ca540c39854db7bec57f4fa3cbd06` | `cb35260c4bcc4917a1ad5dff368ddb039ea8b3c26b8410bff49e7eec737a57f4` |
| AArch64 | `a748d6a1267f5ec577c08598f9c8069acc064b3e4847506ecd9a6fcf45397d07` | `7e7789dc653e5a7c26f46b85e4a135335da2e8e9b290845bb681c7ef33de126f` |

Wait for the Admitted report and the final menu prompt on console 1.
Press Enter. Both profiles here use the text menu. Figures 1 and 2
show the earlier builds, before the public check and password policy
in D29. They record the original public browsing boundary.

![Recovery menu with Browse files selected and protected actions unavailable](assets/kurafs-stage7/x86-64-recovery-menu.png)

*Figure 1. Sumi recovery on x86_64, 1280 × 800. Browse files opens the
public access notice. Press Escape at that notice to go back.*

Choose **Browse files** and press Enter at the notice. In both guests
`rescued` started `/boot/bin/fude`. Run the five commands shown in
Figure 2 on these fixtures. Check the directory names, empty home
listing, image marker and denial as well as the public status.

![Recovery shell showing the public files, an empty home listing and access denied for detailed status](assets/kurafs-stage7/aarch64-public-shell.png)

*Figure 2. Sumi recovery on AArch64, 1280 × 800. The test image has
private homes. An empty listing alone says nothing about whether a home
exists.*

In both graphical guests `exit 12` returned to the console without
requesting a restart. A shell exit status cannot stand in for the
confirmed menu action. In the text profile ordinary `exit` and the Shift
repeat’s `exit 12` both returned to the banner.

### Console controls and service budgets

1. Use a disposable copy as above. Repeat on the text profile using
   `console-recovery`. At the banner press Enter and choose Rescan.
   Press Enter on the default Cancel. Open the question again, select
   the action and press Escape. Neither path may reach `init`.
2. Reopen, select the action and confirm. Require an orderly stop,
   fresh read-only admission and a new banner. Repeat the rescan.
   Apply the same two cancellations before confirming Restart in the
   text profile or Shut down in the graphical profile.
3. With QEMU's `-no-reboot` require a clean exit and a matching kernel
   power event. Compare the source disk with the saved copy by SHA-256.
   Separately omit the Kura drive and confirm local power with no
   account database available.

Both targets passed. Each populated session logged three admissions
and three closes with zero attempted source writes or flushes. The
source hashes matched. Each populated session logged one `kurafsd`
reserve held across both rescans. Only this service has
`keep_reserve` in the [recovery configuration](../../../user/conf/rescue.conf).
The graphical checks included two more repeats on explicit recovery
after the kernel and drain changes. The final Shift check used both
profiles. Copy the disk after ordinary guarded refresh. Hold Shift for three
seconds from `keyboard open` and require `boot: Shift held`. Both
architectures completed the same public inspection, cancellations,
two rescans and confirmed power action for each profile. Each of
the three opens and closes logged
zero source write or flush attempts. The source matched the copy made
after refresh.

On a separate disposable copy of each graphical Shift fixture, allow
ordinary startup with no key held. At login press Tab twice, then Enter.
Both guests displayed the administrator permission form. Press Escape.
Both returned to login without a power action. This check supplied no
password. The host test `power_before_login_needs_a_verified_administrator`
checks the policy decision.

The table gives maximum observed frames **at admission and confirmed
actions** in two text runs and four graphical runs per target. Sampled values
can miss a transient peak. The guest had 512 MiB and four TCG cores.

| Guest and profile | kurafsd | ramfsd | rescued | console1 |
|---|---:|---:|---:|---:|
| x86_64 text | 1774 | 154 | 146 | 4195 |
| AArch64 text | 1495 | 147 | 147 | 4186 |
| x86_64 graphical | 1774 | 154 | 147 | 4195 |
| AArch64 graphical | 1497 | 149 | 148 | 4186 |
| Frame cap | 32768 | 16384 | 16384 | 5120 |
| Reserved frames | 2048 | 1024 | 1024 | 0 |
| Reserved kernel bytes | 2097152 | 2097152 | 1048576 | 0 |

An independent x86_64 check also sent Ctrl+D at the banner. The D29
runs below add verifier startup failure. Physical keyboard removal, loss
of a running verifier during verification and a stalled rescan teardown
remain open in guests. The late drain cases exercise the original normal
writer.

### S02 development checks

**Before D29.** Synthetic replies exercised scope, expiry and
cancellation inside the [storage service](../specs/2026-12-21-sumi-kura-stage7-grants.md).
Mounted tests rejected changed media during a read even when the
requested slot still matched. One case changed the provisioning
boundary only during the survey, then restored the original record.
The service discarded the list and revoked the verifier connection.

**D29 on the 7B working tree.** Sumi 0.1.0 development, base
`a5fe897292fd1ae61cf84ea7833d66c99f0ef615`. The [focused host checks](2026-12-21-sumi-kura-stage7-plan.md#development-evidence)
passed 864 tests in 25 invocations with two existing display capture
tests ignored. A separate verifier ran 443 overlapping tests. The
two desktop budget assertions in the plan remain open outside these
filters. This evidence predates final qualification.

The [public check cases](../../../crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs)
exercise cancellation, expiry and redaction. Tests of the [worker](../../../user-std/accountd/src/recovery.rs)
and [private inputs](../../../user-std/kurafsd/src/rescue/inputs.rs)
cover bounded account reads, pending saves, policy membership, retry
limits, imported user IDs above 65534 and secret removal. Host tests
also exercise input loss, stale requests and unreadable ring slots.
An older readable root cannot establish which password is current.

On macOS 27.0.1 (arm64), rustc 1.98.1 and QEMU 11.1.4, use four TCG
cores, 512 MiB, VirtIO and disposable test disks. Run each case separately
with `cargo xtask kura-boot CASE --arch ARCH`. On both `x86_64` and
`aarch64`, `console-recovery`, `graphical-recovery`, `console-shift`,
`graphical-badsystem`, `graphical-latedrain` and `normal-noaccounts`
passed. The late drain refused a recovery writer. Loss of accounts
during ordinary startup led to recovery without opening account setup.

For the following manual checks, start a separate copy of the graphical
recovery fixture each time. Use only its synthetic test accounts. Hash
the source after any fault preparation and again after confirmed power
off or restart. The table gives the SHA-256 digests before injecting
the verifier startup fault.

| Guest | Kernel | Boot module |
|---|---|---|
| x86_64 | `77378ed7b6b054195dce571cf52f1641339ca540c39854db7bec57f4fa3cbd06` | `fd94bf2f74dcb2e067d0e55d6127c0bd814d57a4db2de183431fd5f032234137` |
| AArch64 | `a748d6a1267f5ec577c08598f9c8069acc064b3e4847506ecd9a6fcf45397d07` | `1c5344b8b7ff258026e90227bddd6c554d719e06be9ca6218006a0d3e5d521f2` |

| Exercise on each guest | Observation |
|---|---|
| Run `kura check` on an intact disk. Start **Check for damage** from the menu and cancel with Escape. | The shell reported no damage and no repairs. The menu showed incomplete coverage before cancellation. |
| Place a readable child under a rescue-owned mode 0700 directory, leave `service/accountd/new.ready` pending and damage a separate test data block. | Lookup hid the child. The check reported findings without a path or count. The current administrator could not open Inspect. |
| Boot with the missing account record from `normal-noaccounts`. Try both routes to details, rescan and shut down. | The shell and menu refused protected reads. The local controls still worked. |
| On a simulated copy, commit a pending account save and damage both ring copies of that new commit. Verify that only the previous root opens. | `kura status` showed read-only access. `kura status --details` refused access before a password prompt. |
| Damage only the executable header of the boot copy of `account-check`. | The verifier failed to start. Public status worked. Detailed status and Inspect remained locked without prompting. |
| Try Inspect with an ordinary user. Cancel a new prompt with Ctrl+D. Authenticate separately for the list and the selected preview. | Inspect refused the ordinary user. The read-only preview matched the selected commit, 11 to 10 on x86_64 and 8 to 7 on AArch64. It offered export advice. |
| Authenticate separately for `kura status --details` and Inspect. Return with `exit 12`, rescan, then confirm restart. | Both reports opened. The shell exit alone triggered no restart. One verifier served both mounts. Samples after verification reached 4,996 frames on x86_64 and 4,993 on AArch64 out of 16,384. |

In two more runs per architecture, let the menu check finish, rescan
and request Inspect. On an intact disk the check found no damage and
a fresh administrator password opened the report. With the pending
save and damaged block, the menu reported findings without details
and Inspect remained locked after rescan.

All 18 source digests matched before and after each run. All 26 mount
and close cycles reported zero source write or flush attempts. The
independent verifier inspected the first 12 runs. The damaged ring
and the four extra menu runs followed that review. The frame samples cannot
establish peak use. The fixed boot driver supplies no live media change
counter. These tests make no claim about physically swapping identical
disks. The next section covers private copies. Rewind execution belongs to 7D.

## Stage 7C export checks

These are focused development checks for S04, S05 and parts of S02
and R04 under D22 and D30. They used successive working changes over
`a5fe897292fd1ae61cf84ea7833d66c99f0ef615` on the development Mac.
They do not constitute a qualification run on a single revision.

### Host checks

The [export checks](../../engineering/kurafs/independent-recovery.md#verify-a-resumed-export-on-the-host)
passed 17 unit tests and 27 integration tests. A wider selection of
129 export tests also passed. The selections overlap. The service
selection passed 103 tests, the two menu libraries passed 33 and 57,
and the focused protocol checks passed 11. Independent verification
also covered account lookup and password checks. The host fixtures
exercise consent, connection loss, cancellation, stale roots, changed
devices, failed flushes and interruptions during publication. They
include two real source roots at the same commit number. The second
root received a separate copy. A matching retry reused the first
verified copy for that root.

A fragmented file that exceeds 8,192 damage details must earn no
credit on restart. The regression checks that no truncated partial
pair appears and that the next healthy file still copies.

### Guest checks

Run `cargo xtask kura-boot graphical-recovery --arch x86_64` and
repeat with `--arch aarch64`. Both passed, as did `rescue-export`
and `rescue-export-pool` on both targets. The latter two test detection.
Use the [second disk fixture and instructions](../../contributing/kurafs/independent-recovery.md#test-the-second-disk)
to check file contents. The interactive checks used QEMU TCG, four
CPUs, 512 MiB of RAM, VirtIO GPU, synthetic accounts, a disposable
128 MiB source and a separate 36 MiB target at slot 8.

| Action | Guest and destination | Observed after shutdown |
| --- | --- | --- |
| Select the private home, authenticate for review and again for copying. On FAT32 acknowledge the loss of privacy separately. | x86_64 to Kura and AArch64 to FAT32 | The reader found the expected private note and one closed version 2 record. Kura retained the owner, group and private mode. |
| Reboot with those destinations and repeat the selection. | Both private copies | Each reader found one note and one record. FAT32 stayed byte-identical. Kura kept both object identities, metadata and contents. Closing Kura can change the disk image. |
| Clear the clean flag in both FAT copies before the next boot. | AArch64 to FAT32 | The owner could check the previous copy read-only. The target still differed from its clean image in exactly the two flags. |
| Select the damaged public folder, request best effort and inspect the range before confirming. | x86_64 to FAT32 and AArch64 to Kura | One verified file, one partial and one skip. The report matched the substituted range `0..131072`. The reader checked every zero and every healthy byte. The excluded file and a complete copy of the damaged file were absent. |

The independent verifier checked the seven runs in the table,
including regenerated sources, unused media, destination records
and file contents. After adding the per-file damage limit, both
graphical boots and the two damaged-folder runs passed again.
All nine interactive runs shut down through the menu, preserved
source digests and reported zero source write and flush attempts
at admission and close. Earlier development runs also exercised
public copies on clean media and the opposite private target pair.

The 7D checks below repeat the two-root case through the rewind menu. Peak memory,
physical device replacement and exhaustive cuts remain outside this
evidence. The fixed driver cannot distinguish identical media swapped
without an observable identity change.

## Stage 7D action checks

These are development checks of selected S02, S03, S05, R02 and R03
paths on the Stage 7 working tree over `a5fe897292fd1ae61cf84ea7833d66c99f0ef615`.
Use the [engineering procedure](../../engineering/kurafs/independent-recovery.md#exercise-a-source-action)
and the [regression guide](../../contributing/kurafs/independent-recovery.md#follow-a-confirmed-change)
to reproduce them. These checks cover one-step guest rewinds. Longer
rewinds and fault injection use simulated disks.

### Host and interruption checks

```sh
cargo test --locked --offline -p sumi-kurafs --lib -- pool::recovery:: pool::rewind:: pool::trial:: pool::compat:: pool::system:: pool::install:: format::system::
cargo test --locked --offline -p sumi-kurafs --lib -- gpt::
cargo test --locked --offline -p sumi-proto --lib -- kura::tests::rescue::actions every_message_has_its_ordinal ordinals kura::tests::system::
cargo test --locked --offline -p sumi-blk --lib -- a_writer_is_exclusive rescan_waits_for_a_closing_reader close_unpins
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue:: export:: rewind_view:: blk:: system::
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p rescue --lib
cargo test --locked --offline -p sumi-rescue --lib
```

The seven selections passed 111, 9, 9, 3, 124, 41 and 58 cases,
respectively. Additional focused tests cover the image writer, account
service, restart latch, shared history reader, legacy fixtures and
maintenance responses. The selections overlap.

| Check | Result |
| --- | --- |
| Reader still in flight | The block dispatcher refused a writer until the reader drained. With admission refused, each confirmed service action stopped after one failed open. |
| Changed evidence | Stale tickets, changed principal or connection, a replaced slot, unreadable evidence, incompatible data, unsafe guards and changed ownership blocked publication. A lost final reply retired the menu. A matched denial left it locked. |
| Compatibility | Rejected checksum-valid application registry records with invalid grant tags or references. An older default still boots. Try and Keep require the new data declaration. |
| Publication | Tested stale selectors, failed record updates, consumed and missing trial volumes, a lost flush, repeated cuts, retained quarantine, discarded progress and a later commit. Independent readback caught a silently retained slot. |
| Wrapped ring | Removing 64 before 63 could restore a revoked administrator during rewind to 62. The original implementation exposed 63 in both an ordered cut and a torn write with a sole timed head. After ordering and verifying intermediate removals the tests admitted only 64 or 62. |

### Two architectures

For each architecture run `cargo xtask kura-boot graphical-recovery` and
`cargo xtask kura-boot graphical-shift` with `--arch x86_64` or
`--arch aarch64`. Both launch checks passed. Replay the interactive
cases with the [synthetic fixture](../../../crates/sumi-kurafs-serve/examples/recovery_actions.rs),
TCG, four vCPUs, 512 MiB RAM, VirtIO display and disks and no network.
The trial volume is a sealed copy of the same system with a different
identifier. The fixture writes the starting selectors directly.
It does not exercise the updater or a preserving reinstall.

| Exercise | x86_64 | AArch64 |
| --- | --- | --- |
| Consumed trial → Keep | New default, commit 27 | New default, commit 27 |
| Armed trial → Discard, rescan, Inspect | Prior default, commit 27 | Prior default, commit 27 |
| Start with a trial armed, stop at login and start again | Consumed at 32, default at 33 | Consumed at 32, default at 33 |
| Rewind after first choosing to copy the sample folder | 13 → 12 | 10 → 9 |
| Commit `renewed` to the rewound source, reopen and export again | New 13 | New 10 |

Keep and Discard changed only the two installation copies. Both left
the current note intact. After Discard the supervisor replaced the
storage session and retained its separate verifier. A new password
check returned detailed health for commit 27. In the two-boot exercise
only the first start logged the trial handoff. Both reached login with
the attempt consumed and the old default intact. These two stops used
the monitor at login. Recovery exercises shut down through the menu.

On each architecture the copy ended the first rewind review. Each fresh
review required its own password, exact phrase and fresh Apply proof.
Each trace showed the read-only views retired before exclusive
acquisition and the writer released before verification. `earlier`
survived the rewind. On each architecture we repeated this sequence
with both a FAT32 destination and a dedicated Kura export pool. The
independent FAT32 reader and a read-only Kura open found `current`
and `renewed` under different names. The Kura check also verified
the owner, group, permissions and size. Both formats left the new
source byte-identical on the second export.

These are short disposable QEMU runs. The tests do not establish
physical hot-swap behavior, exhaustion limits or complete R02/R03
and S02/S03/S05 coverage. Keep the full campaigns held under D22–D23.

## Stage 7E preserving reinstall

Focused S08, R02 and the preserving part of R06 on the development Mac
with the 7E changes over `7c65adab`. D17, D29 and D32 apply. These are
short development checks. Use the [guest procedure](../../engineering/kurafs/independent-recovery.md#verify-a-preserving-reinstall)
and [host commands](../../contributing/kurafs/independent-recovery.md#change-the-preserving-reinstall-path)
to repeat them.

**H · Host.** The first full desktop media builds ran out of transaction
space on both targets despite a passing small fixture. The builder now
commits bounded batches and publishes the manifest last. The desktop
readback, boot pin, image contents and pending-trial refresh checks
passed. Service and engine tests rejected missing pins, swapped media,
altered payloads, wrong architecture, unsupported schemas, absent or
ambiguous defaults, unresolved trials and inadequate room. The
[publication tests](../../../crates/sumi-kurafs/src/pool/recovery/reinstall/tests.rs)
covered cuts, lost writes, each failed flush and media changes.
A cold payload read failure left the commit as the last confirmed step.
The service distinguished a failed first write from a lost independent
reader after both selector readbacks, with no retry. A complete
unselected system can survive an interruption.
No cut selected the replacement as default. The menu exercised both
Cancel choices and required a fresh proof for Apply.

**G · Guests.** Both x86_64 and AArch64 ran `graphical-recovery` and
`graphical-shift`. For the follow-up keyboard runs use QEMU TCG, four
virtual CPUs, 512 MiB RAM, the 320 MiB disposable primary and the matching
128 MiB read-only second disk for reinstall. Boot the normal kit without
Shift for the trial. The two profiles used the same kernel per target.

| Target | Kernel SHA-256 prefix | Recovery initrd prefix | Normal initrd prefix |
| --- | --- | --- | --- |
| x86_64 | `29ff8925367c3635` | `76bd865e4e770340` | `f58997a938c1713d` |
| AArch64 | `a748d6a1267f5ec5` | `4124eb6bb10a902d` | `49b3d93aad240ff2` |

On each target the synthetic administrator reviewed and confirmed
separately. The trace showed retirement of the read views, exclusive
acquisition, release and read-only verification once each. The new
system ran once with a notice at graphical and console login. Without
Keep, the next boot used the previous system. On separate copies, Keep
and Discard in recovery selected the intended system on the next boot.
An invalid UTF-8 service configuration in the trial sent init back to
recovery. The next boot reached login on the old default.

With the previous configuration broken, reinstall still armed a trial.
Keeping the working replacement allowed another normal login. Without
Keep, the next boot returned to recovery. With both configurations
broken, two consecutive starts entered recovery, first from the trial
and then from the previous system.

**X · Stopped disks.** Both hashes matched the starting images before
the second proof. The installation medium remained byte-identical after
shutdown. An independent host reopen found one new sealed volume, the
original default and an armed trial at commit 17 (18 with the broken
default). Checks against the saved original covered installation and
volume identities, provisioning boundary, four account files, service
login history, an application marker, a home document and its distinct
snapshot version. A separate committed home write survived both
decisions. A real login on console 1 wrote and read back `kept`.
The stopped disk and the next boot without Keep retained those bytes
and the expected single login record at commits 27 and 28.

Normal guests stopped at login or after shell exit via the monitor.
Recovery actions used menu shutdown. These checks use the same build,
synthetic file contents and one kind of startup failure. They do not
qualify hardware removal, peak memory, every power cut or a release
upgrade. The separate 7F runs follow.

## Stage 7F blank installation and setup

Focused S07–S09, R05, R06 and C02 development checks on the changes
over `a654380031f653580d98020665b056c9693c3044`. See the
[host commands and guest procedure](../../engineering/kurafs/independent-recovery.md#interrupt-the-writer-on-the-host).
These runs use synthetic accounts and separate disposable disks under
QEMU 11.1.4 with TCG, four CPUs, 512 MiB and VirtIO graphics. Repeat
them for qualification on the final revision.

**H · Interruption and refusal.** On the 48 MiB simulation, sampling
one cut at each of 196 write and flush prefixes gave one still-blank
disk, 193 blocked installations and two fully published images.
Independent checks covered malformed and mismatched tables, a torn
last sector, a read failure or nonzero final byte, a different device
with the same short ID, source changes, lost confirmation and missing
readback. Host launch, creation without explicit replacement and
refresh refused to complete pending images. The two ignored
`desktop_editor_bundles` tests built real x86_64 and AArch64 bundles
and verified their installation on new 512 MiB desktop images.
Profile tests retained user changes and removals.

**G · Both architectures.** On the 320 MiB graphical fixture, a
wrong line, cancellation, a write-protected disk and a nonzero final
byte each left the full target digest unchanged. Correct confirmation
gave one verified result. An ordinary boot with a pending first
sector alone, the guard still present with both GPTs, or a single
remaining marker byte returned to recovery without a setup prompt
or disk change. Booting an installed fresh disk with the VirtIO
read-only flag initially exposed a writable mount and a failed commit.
After the fix the mount reported `ReadOnly`, opening account storage
was denied, no setup prompt appeared and the disk digest matched.
The ordinary and recovery boot modules each had 36 paths. Checks
of both archives, the four ESP files and installation media found
no account payload or complete password hash in the boot images.

**G · Accounts.** Stop at setup and boot the same state again.
On both targets, console 1 created one administrator after confirmation.
Provisioning preceded login. Returning to console 6 showed the
graphical login form. `normal-firstboot` logged in both immediately
and on the next boot. `normal-firstboot-cut` finished from the saved
record without a new administrator. `normal-noaccounts` refused setup
on an established installation. Focused host tests exercised competing
setup attempts, interrupted file publication, missing files beside
the save marker and 0, 1, 256 and 257 byte passwords at both entry
points. Only lengths 1 through 256 are allowed.

**X · Focused 6M-6.** The administrator created the ordinary
`shelltest` user on console 1 and set its password. The
[fixture](../../../crates/sumi-kurafs-serve/examples/recovery_actions/journey.rs)
saved two editions of a private document, retained the earlier one
in a snapshot and damaged the default system configuration on a copy.
After administrator inspection, owner-approved export produced one
verified FAT32 file and left the primary digest unchanged. Preserving
reinstall armed the replacement. The trial login read `later edition`
and wrote `kept`. The following stopped-image checks passed.

| Architecture | Exported | Armed | Consumed after login | Kept |
| --- | --- | --- | --- | --- |
| x86_64 | 21 | 22 | 26 | 26 |
| AArch64 | 19 | 20 | 24 | 24 |

Numbers are pool commits for this run. Keep changed the selected
system in the installation record without another pool commit.
Each comparison checked the account files, expected login history,
home ownership, volume identities, provisioning boundary, snapshot,
application marker, Edit files and exported content. The next ordinary
boot accepted the second user's login without a trial notice.
This exercise covers a single matching build and deliberate fault.
It does not qualify every cut, real hardware or an upgrade.

## Stage 7G pressure, alerts and cleanup

These are development checks for S06 and the [Stage 6 handoff](2026-12-17-sumi-kura-stage6-plan.md#moved-to-stage-7),
on changes over `81020637`. Host aarch64-apple-darwin, Rust and Cargo
1.98.1. Use [the repeat procedure](../../engineering/kurafs/space-and-alerts.md)
for test filters, clocks, disposable images and expected results.
These observations do not qualify another revision.

### Space, D09 and D34

Repeated the nine distinct [S3 checks](2026-12-21-sumi-s2-baseline.md#s3-follow-up),
also running the four engine cases without default features. All passed.

- In `a_full_pool_answers_no_space_and_recovers_after_normal_retention`,
  the ordinary 32 MiB single-copy pool retained the pre-unlink root
  through three refusals and recovered after normal expiry. In
  `a_full_pool_answers_no_space_and_recovers`, the doubled profile
  recovered on attempt three with four roots. In
  `only_the_export_destination_shortens_history_under_cross_kind_pressure`
  the two 40 MiB copies began identical. Only the Kura destination
  shortened the keep on this pressure, retried and read back the copy.
- In `sync_retries_when_full_preserves_history_under_cross_kind_pressure`
  a 40 MiB build with six files each taking one tenth of usable space
  needed six passes. The first refusal originally
  said only `share/big1: NoSpace`. Each of five refusals now identifies
  the refused path and retained rewind points. The one-eleventh case
  `sync_retries_when_full` still finished with internal retries. An
  oversized interactive refresh on the same roots got plain `NoSpace`
  and committed nothing.
- `only_usable_rewind_blocks_count_toward_a_diagnosis`,
  `rewind_diagnosis_is_specific_to_one_refused_write` and
  `a_named_snapshot_is_not_rewind_room` check attribution and isolation.
  The explanation concerns one reservation. No timing promise, policy
  change, guest error change or durable release follows.

### Holds and alerts, D10 and D11

Before the fix, overlapping requests in a drain could defer publication
for 150 seconds. At refill a NOTICE could start deferring at second
240 while accounting started 30 seconds later, moving the end from
360 to 390. A held acknowledgement could also publish an unrelated
edit, advancing revision 2 to 3. All three regressions now pass.

| Observation | Result on the host |
| --- | --- |
| `overlapping_approvals_including_reads_obey_every_rolling_window` | Chained a clean, volume list and status reads over 1,200 simulated seconds. Peak 120 seconds per rolling 240, seven hold resumptions and a completed scrub. |
| `a_foreground_commit_under_a_hold_invalidates_an_approved_read` | Timer published a client change. Stale consumption returned `BUSY`. |
| `held_dispatch_wakes_admin_and_owner_before_any_scan_or_publication` | Known Damage reached the administrator, an owner bump reached its owner and public Degraded reached the ordinary feed. No leaked filename, file count or hidden sequence gap. Held dispatch and worker attempts measured zero reads, writes and flushes. After release the acknowledgement measured 20/8/2 and scrub 36/0/0. |
| `a_held_damage_alert_obeys_the_hour_and_only_overruns_the_admin_ring` | Replay, one-hour limit and overrun left the ordinary feed unaffected. |
| `a_held_acknowledgement_does_not_force_an_unrelated_foreground_commit` | Revision stayed put until explicit sync. The queued dismissal applied on an unheld turn. Explicit login quota discovery can still access disk. |

On **x86_64 and AArch64**, QEMU 11.1.4 TCG with 512 MiB and four CPUs,
`normal-firstboot` and `normal-firstboot-cut` both passed. On separate
copies of each stopped normal image, two consoles logged in as the same
synthetic administrator. Console 1 requested `kura status --details`.
The action and revision in the approval were unchanged before and after
the second console's operation.

1. With the `prepare alert` fixture, a healthy public report preceded a
   read of the damaged sample. Console 2 received a device error and
   `Kura: Storage degraded` at the prompt while approval was pending.
   Console 1 cancelled and found the pool degraded.
2. On the clean copy a foreground save on console 2 invalidated the
   pending read. After approval, console 1 got `BUSY` without a second
   prompt, read `saved` from the changed file and found the pool healthy.

No panic or test password appeared on the guest serial output of these
four manual cases. The original stopped disk digests were unchanged.
Cross-account filtering, disk counts and exact timing come from host
tests. These guests did not exercise desktop panel presentation.

### Cleanup wave B

Reconciled the original reviews in the [Stage 6 plan](2026-12-17-sumi-kura-stage6-plan.md).
Historical counts and experiments remain observations of their own builds.

| Review | Disposition and evidence |
| --- | --- |
| 6G-R | One budget from PREPARE through drain, NOTICE, consumption and disconnect. See the trace above. Keep `busy_volume` at consumption so a saved version or membership conflict gets the specific explanation instead of 40 generic preparation retries. `saved_versions_refuse_an_approved_volume_removal_without_publishing` and the CLI refusal tests passed. Replayed both no-pool profiles and login persistence. Earlier guest results stay dated. |
| 6K-1b | Assigned to 7C. `BlkNode` pairs device and reply floor. Inspection tries once, admission retries opens for two seconds and an export reply has a five-second floor. Per-call waits, attach, information requests, reads and scan costs are distinct. See `blk.rs`, the export module comments, `the_probe_says_what_is_in_the_bay` and `inspection_tries_once_and_admission_for_two_seconds`. |
| 6K-4b | Round four items 1–9. K-E4 retains ruling 17 and distinguishes damage from loss. K-E2 and K-E4 counts 112 and 32 are historical (7G discovery 138 and 39). Keep the recorded rebase, destination step and attribution of rulings 21–23. K7 covers normal and freeing refusals and excludes quiet reservations. K-E2's two-record estimate remains conservative. Repeated the six retained size cases, room, readback, cancellation, partial mode and rename failure tests. No repeat of the historical 220-case sweep or claim about simultaneous rename and cleanup failure. Verified staging can already have set-id bits before rename. D09 settles the extra release policy. |
| 6K-6a | See the export checks below. Keep Sumi-only mutation coverage open. |
| 6M-2 | Rechecked boot-media and whole-hash guards, synthetic seed selection, replacement refusals, account store errors, paths, exact tolerated exits and crash and give-up controls. No passwd or group fallback found in Brush's Sumi lookup. Its upstream test was inspected only. D13 and D16 supersede the earlier defaults. No cleanup of existing ESPs. |
| 6M-3a | Prior fixes in 6M-3b-1 stand. Checked fresh flags including minimal features, ambiguous durable marks, failed and read-only pools, control handles, default-system and export refusals, first-boot guards and messages. The `NewFile` descriptor and historical K-L1 and K-R5 qualifications remain. |
| 6M-3b-1 | Prior fixes in 6M-3b-2 stand. Rechecked setup publisher and bind restrictions, session views, read-back, pending home removal before reading, account base and setup messages. The creation comment describes the caller's copy. Retain the recorded wrapping and historical ruling attributions. Guest-only worker submission and authentication gates still need mutation checks. |
| 6M-3b-2 | K-R3 now names `Cause::explain` and K-R7 cites the wait and first-question tests. `the_first_question_after_a_pause_is_logged_after_the_flush` covers both pause reasons. `prompts_and_echo` pins the login-ready action. The pointer test clicks. Replay comments and `the_first_boot_scripts_take_only_their_own_logs` cover step tags including nested sequences and wrong-console input. Replaced the two-second pause with observed readiness. Password typeahead echo remains unmeasured. |

### Export cleanup checks

- `export_requests_enforce_both_byte_limits_and_a_clean_status`
  rejects a non-OK header and pins the 1,044-byte legacy plan and
  1,024-byte selection envelopes, including a multibyte boundary.
  Existing constants and encodings stand.
- `the_export_is_asked_inspected_admitted_planned_and_ended` rejects
  malformed folders even past the decoder. `a_private_folder_is_not_exported`
  pins the public preview wording without ruling out authorized export.
  `repeated_admission_by_the_holder_preserves_the_original_session`
  checks `Order`, original deadline, expiry, fresh inspection and no
  writes. `the_steps_go_in_order` covers a competing connection's `Busy`
  before copy review.
- `rescue_only_search_does_not_authorize_public_export` and
  `browsing_and_selection_intersect_public_and_held_rights` cover
  ancestor search and held rights. `public_selection_uses_the_inode_kind_and_rejects_service_storage`
  checks special mode bits and a synthetic symlink stat. The engine
  refuses link creation, so the fixture no longer silently drops one.
- `the_job_id_names_the_export` pins a v1 answer from independently
  packed fields. `recovery_resume_identity_binds_the_selection_and_disk_across_reboots`
  checks the v2 selection and disk binding. No change to job identity.

## Evidence still owed

Repeat the nine [S3 host cases](2026-12-21-sumi-s2-baseline.md#s3-follow-up)
on the candidate. The [handoff](2026-12-17-sumi-kura-stage6-plan.md#moved-to-stage-7)
also requires `normal-nopool`, `graphical-nopool`, `login-persist`,
`normal-noaccounts`, `normal-firstboot`, `normal-firstboot-cut`,
`rescue-export`, `rescue-export-pool`, the pending Sumi-only mutation checks
from 6M-3 and 6K-6a, and a repeat of `desktop_editor_bundles`.
Repeat the corrected graphical fallback check under D04. Repeat the
development checks above together on the qualification revision.
Export disk detection alone cannot demonstrate S04 or S05.
Full suites remain held.

## S10 · Execution and sign-off

D22 permits short focused QEMU checks on both targets during implementation
on the development Mac. Use disposable fixtures, synthetic accounts and
isolated outputs. **Long runs and full suites remain held for explicit
authorization.** Run 6N campaigns only on the owner's separate test machine.
D23 authorizes tooling. Never schedule an automatic campaign.

1. Preflight toolchains, firmware, independent readers, available space,
   fixture origins and output isolation. Refuse personal disks, aliases,
   missing dependencies and out-of-scope runs. Prove these refusals.
2. Select individual cases or manually start an authorized batch. Record
   each completed case. Interrupt the runner and resume only with matching
   revision, tree, fixtures, parameters and environment. Rerun incomplete
   cases from clean inputs. Preserve failed attempts and reject mixed reports.
3. Keep C01's 100,000 damaged images and 10,000 random crash sequences as
   minima. Apply C02 at each persistent boundary including failed final flush,
   lost acknowledgement and a second interruption during recovery. Demonstrate
   that a deliberately lost durable change fails the independent comparison.
4. Cover C03 through 1 TiB sparse geometry. Keep C04 paired baselines and
   6H fairness measurements. The provisional limits are 5% sequential read
   loss, 10% sequential write loss, 10% metadata and mount regression and
   20% foreground p95 increase during scrub. Report duplicate writes
   separately. Fix budgets after baseline measurement and before judging
   results. C05 requires 24 continuous hours. Restart the clock after
   interruption. The optional 72-hour extension needs separate authorization.
   Include C06, R07 and stopped-image checks on the same revision.
5. Record the [required evidence and severity decisions](2026-12-17-sumi-kura-stage6-qualification.md#evidence-and-disposition-q33)
   per case and target. Include commands, seeds, traces, redacted console
   steps, before/after hashes and independent checks. Omit secrets from
   captures. Verify fixtures are detached before cleaning disposable outputs.
   Missing required evidence or unresolved blockers keep qualification open.
   QEMU results make no physical hardware or secure erasure claim.

### Stage 7H runner rehearsals

The [runner procedure](../../engineering/kurafs/qualification.md) describes
the short checks. The [evidence map](2026-12-21-sumi-kura-stage7-evidence.md)
accounts for all 34 original rows. Qualification is pending. No campaign,
full suite or physical hardware exercise ran as part of this rehearsal.

On the development Mac with Rust 1.98.1 and QEMU 11.1.4, the initial
staged development tree `ac014b94c4bb1abbde2f1dc5a809708b3757675d`
used parent `57a5b6b4580718252a5049e8af182d18173f6f33`.
The focused runner, launcher and emulator checks passed after allowing
the local monitor socket. The sandbox had refused that socket.
The `lab7h` selection passed `host/repair` and `host/smoke`. Resume kept
the two original attempts. Seed 7007 produced four damaged images, four
crash sequences and two activity cycles. The comparison rejected a
deliberately lost acknowledged change. Synthetic paired input produced
the expected 50% read loss and a profile mismatch was refused.

Control-C during the first `cut7h` build left no result receipt.
The report retained that interruption and resume ran
`x86_64/normal-nopool` in a fresh directory. It passed, as did
`aarch64/normal-nopool` in `arm7h`. The independent before and stopped
digests matched on both guests. These are development observations.
Repeat them on the qualification candidate. Do not combine their
receipts with later builds.

A later staging tree, `e0a03305ba28025a084489227c32cb6fdc8ec11b`
on the same parent, added independent trace counts and a bootloader
fingerprint. The two host cases passed again under `cand7h`.
The individual `console-recovery` runs on x86_64 (`pc7h`) and AArch64
(`virt7h`) passed with unchanged source, kernel and module hashes and
clean stopped pools. Keep these records separate from the earlier
no-pool checks.

The [command reference](../../reference/kurafs/qualification.md) records
the scope and evidence format. The independent SHA-256 checks establish
byte equality only. External semantic inspection, FAT validation,
architecture exchange, guest mutations, exhaustive boundaries, scale,
sustained fairness, performance comparisons and continuous endurance
remain open under D22 and D23.
