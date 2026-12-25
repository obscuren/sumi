---
title: Verify the independent recovery console
description: Reproduce admission and password checks on disposable boot images and verify export and resume on simulated disks.
audience: engineering
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "5a7657e0f4e1a32d9fdd168bb08aa2df9d3d8fb8"
sources:
  - user-std/logind/src/main.rs
  - user-std/logind/src/dialogue.rs
  - user-std/kurafsd/src/export/tests.rs
  - user-std/kurafsd/src/export/wire.rs
  - crates/sumi-proto/src/kura/tests/rescue.rs
  - crates/sumi-kurafs-serve/tests/export/pool.rs
  - user-std/dispd/src/adminbox.rs
  - crates/sumi-rescue/src/confirm/tests.rs
  - user-std/kurafsd/src/report/tests.rs
  - user-std/kurafsd/src/mount.rs
  - user-std/kurafsd/src/blk.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions/journey.rs
  - crates/sumi-kurafs/src/gpt.rs
  - crates/sumi-kurafs/src/pool/recovery/blank.rs
  - crates/sumi-kurafs/src/pool/recovery/blank/tests.rs
  - crates/sumi-accounts/src/tests.rs
  - crates/sumi-proto/src/kura/rescue/blank.rs
  - user-std/kurafsd/src/rescue/blank.rs
  - user-std/kurafsd/src/rescue/blank/tests.rs
  - user-std/rescue/src/blank.rs
  - user-std/rescue/src/tests.rs
  - user-std/rescued/src/session.rs
  - user-std/accountd/src/setup.rs
  - user-std/accountd/src/store.rs
  - user-std/dispd/src/state/tests/login.rs
  - user-std/logind/src/setup/tests.rs
  - user-std/tools/src/secret.rs
  - xtask/src/main.rs
  - xtask/src/kura/attach_tests.rs
  - xtask/src/kura/recipe_tests.rs
  - xtask/src/kura/refresh_tests.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions/reinstall.rs
  - xtask/src/install.rs
  - xtask/src/qemu.rs
  - xtask/src/arm_boot.rs
  - user-std/kurafsd/src/rescue/install.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall/tests.rs
  - user-std/logind/src/console.rs
  - user-std/dispd/src/login.rs
  - user-std/stdfs/src/main.rs
  - xtask/src/kura/system_tests.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions.rs
  - crates/sumi-kurafs/src/pool/recovery.rs
  - crates/sumi-kurafs/src/pool/recovery/tests.rs
  - crates/sumi-kurafs/src/pool/compat/data.rs
  - crates/sumi-kurafs/src/pool/compat/data/desktop.rs
  - crates/sumi-kurafs/src/format/system.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - crates/sumi-blk/src/tests.rs
  - user-std/rescue/src/change/tests.rs
  - xtask/src/image.rs
  - user-std/kurafsd/src/system.rs
  - user-std/kurafsd/src/export/wire/damage.rs
  - crates/sumi-kurafs-serve/examples/export_disks.rs
  - xtask/src/kura_boot.rs
  - xtask/src/kura_boot/
  - xtask/src/kura.rs
  - user/init/src/boot.rs
  - user/init/src/verifier.rs
  - user-std/kurafsd/src/rescue/tests.rs
  - user-std/kurafsd/src/rescue/inputs/tests.rs
  - user-std/kurafsd/src/serve.rs
  - user-std/accountd/src/recovery/tests.rs
  - user-std/accountd/src/check/tests.rs
  - crates/sumi-kurafs/src/pool/rewind/tests.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
  - crates/sumi-kurafs-serve/src/export.rs
  - crates/sumi-kurafs-serve/src/export/
  - crates/sumi-kurafs-serve/tests/export/
  - crates/sumi-fat/src/dir.rs
  - crates/sumi-fat/src/lib.rs
  - crates/sumi-fat/src/volume.rs
  - crates/sumi-fat/tests/names.rs
  - crates/sumi-kurafs/src/disk.rs
  - crates/sumi-kurafs/src/pool.rs
  - user-std/rescue/src/export.rs
  - user-std/rescue/src/export/screens.rs
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-design.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md
---

# Verify the independent recovery console

Can a local operator still check a damaged installation without granting
access to a previous administrator or changing the source disk?
Use the [7B development record](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#s02-development-checks)
for the scope of each run. These instructions cover focused S01 and
S02 checks on the development Mac, the host portion of the Stage 7C
export checks, Stage 7D source actions, Stage 7E preserving reinstall
and Stage 7F installation and setup. Full campaigns remain held.

## Controls and verdict

Use Sumi 0.1.0 at `34957891612a70ab9ec14331ab8e5995664ee88a`
to reproduce the procedures through Stage 7E. The earlier 7B–7D runs
used the working changes over
`a5fe897292fd1ae61cf84ea7833d66c99f0ef615` on macOS 27.0.1 arm64,
rustc 1.98.1 and QEMU 11.1.4. Use TCG, four virtual CPUs, 512 MiB of
RAM as `xtask` sets it at that revision, the supplied firmware and
VirtIO storage. For interactive checks use the graphical test profile,
a VirtIO display and no network.
Unless specified otherwise start each case with a fresh 128 MiB
disposable boot image. Never attach a run disk or supply owner credentials.

Record the revision, local changes including untracked sources, guest
architecture and SHA-256 digests of the kernel, boot module and prepared
disk. Define the disk baseline **after** preparing a fault fixture.
For inspection and export, fail on any source write or flush attempt
or any change to the source digest. For a confirmed source change,
apply that rule through review. After approval, check the
[permitted writes](#exercise-a-source-action) and verify the stopped
disk. A digest alone cannot detect a refused write. Compare admission
and close counters for every recovery mount that reaches teardown.

In every case fail on a private result without proof, a clean verdict
after an interrupted check, a panic or an unaccounted service failure.

## Repeat a case

1. From the worktree root, use a separate Cargo target directory for
   [the host checks](../../superpowers/specs/2026-12-21-sumi-kura-stage7-grants.md#reproduce-the-host-checks).
   In particular, `a_hidden_account_update_cannot_authorize_recovery`
   hides the newest commit from two independent read-only opens.
   Both may read an older root. Neither may trust its passwords.
2. Run one of the following commands at a time. Repeat with
   `--arch aarch64`. Keep the output and the fresh directory printed
   by the runner. These cases stop at their boot assertions.

   ```sh
   cargo xtask kura-boot graphical-recovery --arch x86_64
   cargo xtask kura-boot normal-noaccounts --arch x86_64
   ```

3. For interactive checks follow the [walkthrough](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#public-browsing-in-the-guest)
   with a fresh copy of the graphical boot files. In the shell, run
   `kura check` and wait for the command to finish before sending another
   key. Run `kura status --details`. Check the prompt and cancel once.
   Repeat with the synthetic non-administrator, then with the synthetic
   administrator. Never retain monitor keystrokes or record the secret.
4. Start a new menu. Request the list and one eligible preview. Expect
   a separate prompt for each. Leave the screen, rescan, and check that
   there is another admission and no surviving authorization. Confirm
   local shutdown. Repeat the restricted read on a copy of the accountless
   test disk under the same recovery boot module. Expect only public access.

## Verify a resumed export on the host

The [Stage 7C cases](../../superpowers/plans/2026-12-21-sumi-kura-stage7-plan.md)
ask whether a repeated commit number can cause a file to be skipped.
Run the host checks with the same revision and compiler controls as
above. These fixtures allocate their own simulated disks in memory.
They require no boot image or attached block device.

**Failure criteria.** Fail if a changed root, byte, damage map or
required attribute earns credit for an earlier copy. Fail on any lost
earlier file, a changed source image, a write or flush to a check-only
disk, a write through a stale session or a successful result after a
failed verification. A planner that runs out of space to check a
directory must refuse the plan. Fail if it returns a partial listing,
treats a short alias as another directory or marks a valid disk damaged
after a size refusal. Compare file counts, exact names and byte strings.
Use modification times in nanoseconds for Kura and local two-second
steps for FAT32.

From the worktree root, use a separate build directory and retain the
test transcripts with the revision and local changes.

```sh
mkdir -p target
CARGO_TARGET_DIR=$(mktemp -d "$PWD/target/recovery.XXXXXXXX")
export CARGO_TARGET_DIR
cargo test --locked --offline -p sumi-kurafs-serve --lib -- export::
cargo test --locked --offline -p sumi-kurafs-serve --test export -- \
  bounded_ guarded_fat_ guarded_kura_ \
  recovery_ a_cancel_ a_disk_swapped_ a_volume_whose_fat_copies_disagree_
cargo test --locked --offline -p sumi-fat --test names -- \
  inspection_bounds_ long_names_at_entry_boundaries
```

| Fixture | Expected evidence |
|---|---|
| [Two real roots](../../../crates/sumi-kurafs-serve/tests/export/kura.rs), `recovery_repeated_commit_numbers_keep_both_versions_and_a_fresh_copy` | Read-only sources agree on the file metadata and commit number. The FAT32 reader sees `notes.txt` with `old`, then `notes (2).txt` with `new`. An identical retry adds nothing. An explicit fresh copy adds `notes (3).txt` with `new`. |
| [Revalidation](../../../crates/sumi-kurafs-serve/tests/export/files.rs) | Change the source behind a matching destination record. Moving a 4,096-byte unreadable range in an 8,192-byte zero file must invalidate the partial pair even though every byte still compares equal. A forged reservation must leave `00000099.TMP` intact. |
| [Admission](../../../crates/sumi-kurafs-serve/tests/export/admission.rs) and [FAT32 checks](../../../crates/sumi-kurafs-serve/tests/export/destination.rs) | A dirty disk with agreeing tables permits a read-only comparison. Disagreeing tables fail admission. Swap the destination after each flush in turn. The replacement accepts zero writes. |
| [Cancellation](../../../crates/sumi-kurafs-serve/tests/export/guards.rs) | Cancelling inside a file drops that file. Check the stopped result, the clean close and the copies already published. |
| [Cuts during staging and publication](../../../crates/sumi-kurafs-serve/tests/export/cuts.rs) | Compare retained copies with an independent reader. Check that each inspection performs zero writes and zero flushes, including on an agreeing dirty volume. |
| Closed resume on both formats | Replace the disk between review and Run when the plan has zero files left to copy. Expect a stale session, zero credited files and no writes to the replacement. |
| [FAT directory cache](../../../crates/sumi-fat/tests/names.rs) | With two entries already cached, set the inspection limit to one. Both a lookup and a listing must fail. Raising the limit to two must let both names through, including one spanning twenty long-name slots. |

For the [destination budgets](../../internals/kurafs/independent-recovery.md#why-a-large-destination-can-stop-planning),
check that one directory with 16,384 entries passes inspection and one
with 16,385 fails. Two individually acceptable directories can still
produce 32,769 visits including their parent entries. Expect refusal.
The long-name case uses 2,000 files in each of two directories. Each
folder fits on its own. Together they exceed the 2 MiB name budget.
On Kura the small test limit of 256 exercises refusal when a second
page arrives. The tests count entries and charged bytes. They do
not measure peak memory.

**Observed on the development Mac.** The commands passed 17 unit
checks, 27 export integration checks and two FAT32 name checks with
the Stage 7C working changes.
The [version test](../../../crates/sumi-kurafs-serve/src/export/record.rs)
rejected a version 1 record even with its correct checksum. The
two-root test compared both complete source images after use. This
exercise creates two fixtures directly. It does not drive a guest
rewind or test the block driver's response to physical removal.
The test process releases the disks on exit. Repeat the commands to
start from newly formatted images after a pass or failure.

The [per-file budget test](../../../crates/sumi-kurafs-serve/tests/export/files.rs)
alternates readable bytes and checksum failures in a small file. Check
that an oversized damage map earns no credit on restart, publishes no
new partial pair and allows a healthy sibling to copy. Include this case
when changing salvage reads or the recovery allocator.

## Check the menu separately

Use the [disposable fixtures](../../contributing/kurafs/independent-recovery.md#test-the-second-disk)
to repeat the [guest results](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7c-export-checks).
The damage preview must identify the first unreadable extent before
the operator approves. The report names both members of the pair.

Use only a disposable second disk. Opening a Kura destination can
finish earlier cleanup there even when the operator cancels at review.
Keep the source counters and digest controls above. Preserve separate
before and after images of the destination for an independent reader.

1. In the [export menu](../../../user-std/rescue/src/export/screens.rs)
   choose a small public folder and leave the copy options unchanged.
   At each confirmation press Enter with Cancel still selected. Use
   separate runs for the two stops. Expect no new exported file.
2. With a synthetic owner, select a private file and a clean FAT32
   disk. Check that the warning requires a separate Space acknowledgement
   and that copying requires fresh owner authentication. Verify denial
   for another user's password. Never retain the typed input.
3. Check a successful copy independently. Compare the selected bytes,
   any numbered names and the format-specific metadata. Repeat for a
   Kura export disk, including the numeric owner, group, mode and exact
   modification time. On agreeing dirty FAT32 expect only a check or
   cancellation. Preserve the dirty image and compare it byte for byte.

These are expected guest outcomes. Record the guest build and results
separately for each architecture. Host results alone cannot establish
menu behavior.

## Exercise a source action

Use the same controls as above. The [fixture](../../../crates/sumi-kurafs-serve/examples/recovery_actions.rs)
starts from a 128 MiB disposable `graphical-recovery` disk. For a trial
it builds a 320 MiB image with a second sealed copy of the same system
and sets the test selectors directly. This checks boot choice. It does
not exercise upgrades between releases. The second disk is a 36 MiB
FAT32 test volume. Never use a personal image as input.

**Pass condition.** Capture the hashes of both images before confirmation.
The source must remain unchanged through review. Confirm one change.
Require one retirement, one exclusive acquisition, release and a
verified result in that order. On the stopped image compare the selectors,
the sample file and the changed 4 KiB blocks with the starting image.
Reject unexplained differences, especially any outside the installation
copies for trial control or newer slots for this one-step rewind.

```sh
cargo build --locked --offline -p sumi-kurafs-serve --example recovery_actions
cargo xtask kura-boot graphical-recovery --arch x86_64
```

Repeat with `--arch aarch64`. In each case use a fresh directory
containing a copy of the test boot's `disk.img` and the built
`recovery_actions` executable. Keep the boot's kernel, initrd and
firmware together. Use the same guest configuration with the new
`source.img` at the primary disk position and `fat.img` as the
second VirtIO disk at PCI slot 8. Attach only these disposable data
disks. Use the test administrator in the synthetic account fixture.
Keep keyboard input and credentials out of evidence.

| Prepare in that directory | Exercise through the local menu | After menu shutdown |
| --- | --- | --- |
| `./recovery_actions prepare consumed` | Review Keep, read to the end and confirm. | `./recovery_actions check keep` verifies the new default. |
| `./recovery_actions prepare armed` | Review Discard and confirm. | `./recovery_actions check discard` verifies the original default. |
| `./recovery_actions prepare rewind` | Select the preceding commit. Copy `/pool/etc/sample` to the FAT disk first. Start a fresh review and enter its exact phrase. | `./recovery_actions check rewind` verifies `earlier` and the retained selector. |

From the last directory run `./recovery_actions recommit`. Reboot
recovery using `reused.img` as the primary and the same `fat.img`.
Export the same folder and shut down. Run `./recovery_actions check reused`
and `./recovery_actions check-fat`. Require `current` in `note.txt`
and `renewed` in `note (2).txt`. There must be no third copy. A
commit number alone cannot justify skipping the second file.

To repeat with Kura, build the companion `export_disks` example and
run its `prepare` in a different empty directory with a copy of the
test disk. Take only the blank `kura.img` from it. Use that disk in
place of `fat.img` on both boots of a fresh rewind exercise. Run
`./recovery_actions check-kura` in place of `check-fat`. It verifies
both files and checks their owner, group, permissions and length
through a read-only pool open.

For a separate two-boot check, prepare an armed fixture from a fresh
`graphical-shift` kit and start twice without holding Shift. At each
login prompt stop the disposable VM and run `./recovery_actions check consumed`.
Require the trial handoff line on the first start only. This exercises
an interrupted session at login. Test clean power-off separately.

Keep the serial log, kernel and initrd hashes, results and block
differences with the revision. Follow the [observed outcomes](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7d-action-checks).
Stop all VMs and release the test images after comparison. The fixture
refuses to overwrite outputs. A clean run starts in another empty
directory with a new copy of the original test disk.

## Verify a preserving reinstall

**Use disposable disks only.** Repeat the [source action setup](#exercise-a-source-action)
on both architectures. Add a normal boot kit from the same revision,
profile and architecture. For example, on x86_64 run the following
commands at the worktree root.

```sh
cargo build --locked --offline -p sumi-kurafs-serve --example recovery_actions
cargo xtask kura-boot graphical-recovery --arch x86_64
cargo xtask kura-boot graphical-shift --arch x86_64
```

Repeat both boots with `--arch aarch64`. In a new directory copy
the example executable and the recovery kit's `disk.img` and `install.img`.
Run `./recovery_actions prepare reinstall`. This creates a 320 MiB primary
disk with a document, an earlier snapshot, a marker in applications and
a saved provisioning boundary. Keep `disk.img` and `boundary` for the
[offline checks](../../../crates/sumi-kurafs-serve/examples/recovery_actions/reinstall.rs).
Use `source.img` as disk 0. For this recovery boot only, attach
`install.img` in place of the export disk with these QEMU arguments.

```text
-drive if=none,id=disk1,format=raw,readonly=on,file=install.img
-device virtio-blk-pci,drive=disk1,disable-legacy=on,addr=0x8
```

Follow the [review and authorization steps](../../administration/kurafs/independent-recovery.md#reinstall-from-the-running-build).
Compare both disk hashes before the second proof and check the medium
again after shutdown. Require the same exclusive transition as above.
Run `./recovery_actions installed armed`. Require one new sealed system
and the original default. Keep a stopped copy at each branch point.

For each branch start in a fresh directory with copies of `disk.img`,
`boundary`, the example and the indicated input named `source.img`.
Use the normal kit without pressing Shift unless the step calls for
recovery. Stop the VM before each disk check. The commands in the table
are arguments to `./recovery_actions`.

| Starting point | Exercise | Expected result and check |
| --- | --- | --- |
| Armed image | Start once and stop at login. | The trial notice appears. `installed consumed write` checks the disk and adds a committed marker on a new copy named `written.img`. |
| Armed image, separate copy | Switch to console 1, sign in as the synthetic `shelltest` user and run `echo kept > /home/shelltest/live`. Read it back and exit. | `installed consumed live` checks that file and the single login record. Start normally again and repeat the check. Expect the previous system without a trial notice. |
| `written.img`, three separate copies | Start normally, choose Keep in recovery or choose Discard in recovery. | Run `installed consumed written`, `installed keep written` or `installed discard written` respectively. Repeat after a normal boot for Keep and Discard. Only Keep selects the replacement. |
| Armed image | Run `break-trial` and boot its `failed.img` copy twice. | The invalid service configuration triggers recovery. Next the previous system starts. Require `installed consumed` after each stop. |

Repeat with `prepare broken` instead of `prepare reinstall` to start
with an invalid configuration in the previous system. Keep must still
require an explicit decision. With no Keep, the next boot returns to
recovery. Damage both configurations and require recovery on both
boots. Check [the observed results](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7e-preserving-reinstall)
before retiring fixtures. These tests cover selection and startup
failures within one build. They do not measure media removal or a
cross-version upgrade.

## Verify blank installation and first boot

**Never use a run disk.** Use the Stage 7F changes over
`a654380031f653580d98020665b056c9693c3044`. Record the exact tree,
host and tool versions as [above](#controls-and-verdict). Keep the
kernel, firmware, boot modules and `install.img` from the same build.
Measure disk sizes in bytes and compare SHA-256 digests with QEMU
stopped. Require no writes through review, an unchanged installation
disk and no usable partial installation. Require exactly one initial
administrator after setup. Fail on setup after account loss or on a
second creation after a durable save.

### Interrupt the writer on the host

Run the following from the worktree root with isolated Cargo output.

```sh
cargo test --locked --offline -p sumi-kurafs --lib -- gpt pool::recovery:: --nocapture
cargo test --locked --offline -p xtask -- a_prepared_unpublished_installation run_desktop_installs_edit_once
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- protected_device_cannot_admit_setup_or_a_blank_install
```

The [cut test](../../../crates/sumi-kurafs/src/pool/recovery/blank/tests.rs)
uses a 48 MiB simulated disk and seed `0x7f`. For each write or flush
prefix it samples one power loss. Require a wholly blank image,
a blocked image that fails a second review, or byte equality with the
complete image. The [launcher check](../../../xtask/src/kura/refresh_tests.rs)
also tests a single remaining marker byte with valid partition tables.
Both launcher configurations must leave these images unchanged.
The `kurafsd` test supplies a protected block device. Expect a
read-only mount mode and refusal of blank installation.

**Observed on the development Mac.** With rustc 1.98.1 targeting
`aarch64-apple-darwin`, the engine test sampled 196 cuts. One left
the disk blank, 193 blocked discovery and two matched the published
disk. Publication can reach disk before the final flush returns.
These samples do not cover every write order or physical device.

Check the [image recipes](../../../xtask/src/kura/recipe_tests.rs)
with synthetic accounts. Require setup without reading local users,
explicit seeding only on request for a persistent image, and no
restoration of a modified or missing Edit file on refresh. The
separate `cargo test --locked --offline -p xtask desktop_editor_bundles -- --ignored`
check builds the real bundles with both guest toolchains. Record it
separately. Check 0, 1, 256 and 257 **bytes** with the
[setup](../../../user-std/logind/src/setup/tests.rs) and
[password change](../../../user-std/tools/src/secret.rs) tests. Only
the 1-byte and 256-byte cases pass. The [account store tests](../../../user-std/accountd/src/store.rs)
interrupt each rename and restart twice. Check that a damaged marked
save still blocks setup after the second restart.

### Start a disposable guest

```sh
cargo build --locked --offline -p sumi-kurafs-serve --example recovery_actions
cargo xtask kura-boot graphical-install --arch x86_64
cargo xtask kura-boot normal-firstboot --arch x86_64
cargo xtask kura-boot normal-firstboot-cut --arch x86_64
```

Repeat with `--arch aarch64`. The two console cases cover new setup
and completion from an already saved record. `graphical-install`
checks discovery only. Require a byte-zero 320 MiB `disk.img` at exit.
In that kit inspect both `esp/boot/sumi.initrd` (recovery) and
`boot/sumi.initrd` (ordinary) and the remaining ESP files. Apply
[the builder's checks](../../../xtask/src/image.rs) for account files,
private paths and complete password hashes. Record only the verdict.

For each interactive case, copy the graphical kit to a fresh private
directory. Follow [the manual boot controls](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#public-browsing-in-the-guest).
Use the recovery ESP, attach `install.img` read-only at slot 8 and
attach `disk.img` as disk 0 at slot 3 on x86_64 or slot 2 on AArch64.
Give disk 0 a new `serial=` value of 16 uppercase hex digits encoding
a nonzero number. Record that value with the image digest. For a
normal boot use a separate copy of the ESP with the ordinary module
at `boot/sumi.initrd` and disconnect the second disk.

First cancel at review on an empty target. In separate copies try
a wrong phrase and a nonzero byte at the very end of the disk.
Reject any target change in all three cases. On a new copy complete
[the console steps](../../administration/kurafs/independent-recovery.md#install-on-a-new-blank-disk)
using this fixture. Check the full serial and size, require Verified
and shut down. Start normally. Create a synthetic administrator on
console 1. Never record the prompt input.

In both setup cases record the console number and order of readiness
events. Wait for `first administrator asked for on console 1` before
entering the new name. After creation, and on the next and interrupted
boots, require `login ready on console 1` before entering the login name.
A handover can precede a delayed reply and a flush that discards early
input. Reject any new setup question on an already provisioned boot.
These checks do not measure display latency or password echo.

### Follow the installed disk through a repair

The following procedure composes the [journey fixture](../../../crates/sumi-kurafs-serve/examples/recovery_actions/journey.rs).
It is a focused development check. Full qualification remains pending.

1. Log in once as the administrator on console 1. Run `useradd shelltest`
   and `passwd shelltest`. In the graphical profile watch for
   **Administrator permission** and check the prefilled administrator
   name. Use the private prompt on screen. Stop before the new user
   logs in. Copy the stopped primary as `disk.img` into
   a fresh private directory with the `recovery_actions` executable.
2. Run `./recovery_actions prepare journey` there. Keep `disk.img`
   and `boundary` as controls. The helper adds a private document,
   a snapshot and a changed edition, then damages the old service
   configuration on `source.img`. Use `source.img` as disk 0 from here
   on. Keep `fat.img` through the last check.
3. At each row below stop the VM before running the indicated command
   in that directory. A failed assertion invalidates the run. Preserve
   both images and logs before [resetting](#interpret-and-reset).

| Guest operation | Independent host check |
| --- | --- |
| Start recovery with `fat.img` writable at slot 8. Inspect as the administrator and export the contents of the new user's home as `shelltest` to the FAT root. | `./recovery_actions journey exported` checks a clean destination and `/before-reinstall` containing `later edition`. The primary digest must still match the prepared image. |
| Replace the second disk with read-only `install.img`. Confirm preserving reinstall as the administrator. | `./recovery_actions journey armed` requires the original default and repaired service configuration on the replacement only. |
| Start normally. At the trial prompt log in as `shelltest` on console 1. Run `cat /home/shelltest/before-reinstall` and expect `later edition`. Run `echo kept > /home/shelltest/live` and exit. | `./recovery_actions journey consumed` checks the new file and both console logins. |
| Start recovery and explicitly Keep as the administrator. | `./recovery_actions journey keep` checks that only this decision selects the replacement. |

Every row also checks the FAT copy, account and home bindings, installed
Edit, retained snapshot and provisioning boundary. Do not retry on a
lost reply. Retain the stopped images for comparison.

Finally, start a copy of the kept disk normally. Check that the trial
notice is absent and that `shelltest` can sign in on console 1. Stop
the guest and save the result with the four stopped-image checks.

## Interpret and reset

The inspection runs showed a public verdict, independently authorized
details, denied protected reads on missing accounts and unchanged
source bytes. For a confirmed change, compare the selected system,
account records and content with the expected result for that case.
The [control results](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#console-controls-and-service-budgets)
are samples at session boundaries, in frames and bytes. They do not
measure peak consumption. Keep the serial transcript, selected
non-sensitive screen captures, counters, result and comparison digests
together. Record a timeout as incomplete. On success or failure close
the test guest and check it exited before retiring its disposable copies.
Start the next case in a new directory and verify its original disk
digest against its own fixture.

[All KuraFS topics](../../subsystems/kurafs/README.md)

See [Rehearse KuraFS qualification](qualification.md) for the manual case runner.
