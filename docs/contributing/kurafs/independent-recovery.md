---
title: Test the recovery permission boundary
description: Reproduce a stale account read, trace both clients and check that a protected result stays bound to its request.
audience: contributing
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "1155e2e629d3a85751d919477a2797e676c55926"
sources:
  - user-std/logind/src/main.rs
  - user-std/logind/src/dialogue.rs
  - xtask/src/main.rs
  - user-std/kurafsd/src/export/wire.rs
  - crates/sumi-kurafs-serve/tests/export/pool.rs
  - crates/sumi-kurafs/src/pool/recovery/blank.rs
  - crates/sumi-kurafs/src/pool/recovery/blank/tests.rs
  - crates/sumi-blk/src/lib.rs
  - crates/sumi-proto/src/block.rs
  - crates/sumi-proto/src/kura/rescue/blank.rs
  - user-std/rescue/src/blank.rs
  - user-std/rescued/src/session.rs
  - user-std/kurafsd/src/rescue/blank.rs
  - user-std/kurafsd/src/rescue/blank/tests.rs
  - user-std/kurafsd/src/report/tests.rs
  - user-std/accountd/src/store.rs
  - user-std/accountd/src/setup.rs
  - user-std/logind/src/setup/tests.rs
  - user-std/tools/src/secret.rs
  - user-std/tools/src/bin/passwd.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions/journey.rs
  - xtask/src/kura/recipe_tests.rs
  - xtask/src/install.rs
  - xtask/src/kura/refresh_tests.rs
  - xtask/src/kura/system_tests.rs
  - xtask/src/image.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall/tests.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall.rs
  - crates/sumi-proto/src/storage/latch.rs
  - user-std/kurafsd/src/rescue/install.rs
  - user-std/kurafsd/src/system/tests.rs
  - user-std/kurafsd/src/export/tests.rs
  - user-std/dispd/src/login/tests.rs
  - user-std/dispd/src/state/tests/login.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions/reinstall.rs
  - crates/sumi-accounts/src/files.rs
  - crates/sumi-rescue/src/lib.rs
  - user-std/kurafsd/src/mount.rs
  - user-std/kurafsd/src/rescue/public.rs
  - crates/sumi-kurafs/src/pool/recovery.rs
  - crates/sumi-kurafs/src/pool/recovery/tests.rs
  - crates/sumi-kurafs/src/pool/compat/data.rs
  - crates/sumi-kurafs/src/pool/compat/data/desktop.rs
  - crates/sumi-kurafs/src/format/system.rs
  - crates/sumi-proto/src/kura/rescue/action.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - crates/sumi-rescue/src/menu.rs
  - user-std/rescue/src/change.rs
  - user-std/rescue/src/change/tests.rs
  - user-std/kurafsd/src/conn.rs
  - user-std/kurafsd/src/serve.rs
  - crates/sumi-blk/src/tests.rs
  - user/sumi-rt/src/serve.rs
  - crates/sumi-kurafs/src/gpt.rs
  - crates/sumi-kurafs-serve/examples/export_disks.rs
  - crates/sumi-kurafs-serve/src/export/
  - crates/sumi-kurafs-serve/tests/export/
  - crates/sumi-fat/src/volume.rs
  - crates/sumi-fat/tests/support/mkfs.rs
  - crates/sumi-fat/tests/support/oracle.rs
  - crates/sumi-kurafs/src/disk.rs
  - crates/sumi-kurafs/src/pool.rs
  - crates/sumi-proto/src/kura/rescue/export.rs
  - crates/sumi-proto/src/kura/tests/rescue.rs
  - user-std/kurafsd/src/rescue/password/owner.rs
  - user-std/kurafsd/src/rescue/copying.rs
  - user-std/kurafsd/src/rescue/copying/worker.rs
  - user-std/kurafsd/src/rescue/tests/owner_tests.rs
  - user-std/kurafsd/src/rescue/tests/copying.rs
  - user-std/kurafsd/src/blk.rs
  - user-std/kurafsd/src/export.rs
  - user-std/kurafsd/src/export/
  - user-std/rescue/src/export.rs
  - user-std/rescue/src/export/
  - xtask/src/qemu.rs
  - AGENTS.md
  - docs/invariants.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-design.md
  - xtask/src/kura_boot.rs
  - user/conf/rescue.conf
  - user/init/src/verifier.rs
  - crates/sumi-kurafs/src/ring.rs
  - crates/sumi-kurafs/src/pool/rewind.rs
  - crates/sumi-kurafs/src/pool/rewind/tests.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/check.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
  - crates/sumi-proto/src/rescue/password.rs
  - crates/sumi-proto/src/tests.rs
  - user-std/accountd/src/check.rs
  - user-std/accountd/src/check/tests.rs
  - user-std/accountd/src/recovery.rs
  - user-std/accountd/src/recovery/tests.rs
  - user-std/kurafsd/src/rescue/authority.rs
  - user-std/kurafsd/src/rescue/authority/tests.rs
  - user-std/kurafsd/src/rescue/inputs.rs
  - user-std/kurafsd/src/rescue/password.rs
  - user-std/kurafsd/src/rescue/password/guest.rs
  - user-std/kurafsd/src/rescue/tests.rs
  - user-std/rescue/src/link.rs
  - user-std/rescue/src/proof.rs
  - user-std/rescue/src/proof/tests.rs
  - user-std/rescue/src/tests.rs
  - user-std/tools/src/bin/kura.rs
  - user-std/tools/src/bin/kura/online.rs
---

# Test the recovery permission boundary

Suppose you change which errors a recovery mount tolerates. A disk
can open successfully twice and still supply a superseded password
record. Before changing the opener, demonstrate that the public scan
can continue and that a protected report stays locked.

This guide targets the **Sumi 0.1.0 development build with KuraFS Stage
7F**. Read [D01, D03, D13–D18, D26 and D29–D33](../../superpowers/specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
and [K-R2 through K-R7](../../invariants.md#16-kura-phase-10).
Use the pinned toolchain and cached dependencies at the repository root.
Keep all checks on disposable images with synthetic accounts.

## Reproduce the stale read

```sh
cargo test --locked --offline -p sumi-kurafs --lib a_hidden_account_update_cannot_authorize_recovery
```

Open the [engine fixture](../../../crates/sumi-kurafs/src/pool/rewind/tests.rs).
It changes `service/accountd/hashes` at commit 4, then hides both copies
of the new slot. Both read-only opens still return the marker at commit 3.
The regression fails if `Pool::recovery_head` accepts this older state.
A successful public open and zero write or flush attempts are separate
assertions. Rejecting the mount outright would lose public recovery.

For a new failure, add the smallest case that changes just one fact.
For example, keep a valid newest slot and damage only its twin. Check
that ordinary history can still identify the root while password
verification remains locked. Capture the failure before fixing it.
Follow `uncertain_at_open` from the [ring reader](../../../crates/sumi-kurafs/src/ring.rs)
to the [mounted survey](../../../crates/sumi-kurafs/src/pool/rewind.rs).
Cover a change during the survey as well as a persistent fault.

## Trace both callers

| Boundary | Code to follow | Regression to catch |
| --- | --- | --- |
| Public scan, K-R5 | [Menu](../../../user-std/rescue/src/link.rs) and [shell](../../../user-std/tools/src/bin/kura/online.rs) share `check_page`. The [service](../../../crates/sumi-kurafs-serve/src/management/maintenance/check.rs) decides what leaves the process. | A different connection, sender or token advances a scan. A public reply discloses a revision, count or path, or reports success after interruption. |
| Protected question, K-R4 and K-R5 | [Foreground prompt](../../../user-std/rescue/src/proof.rs), [question decoder](../../../user-std/kurafsd/src/rescue/password.rs) and [authority slot](../../../user-std/kurafsd/src/rescue/authority.rs) | A list approval also authorizes a preview. An expired reply or a second use succeeds. |
| Private inputs, A1–A3 and K9 | [Storage inputs](../../../user-std/kurafsd/src/rescue/inputs.rs), [verifier](../../../user-std/accountd/src/check.rs) and [policy check](../../../user-std/accountd/src/recovery.rs) | A link, unfinished save, old account file or unprivileged user produces a report. A rescan resets the per-name delay. |
| Live disk, driver invariant D17, K-R2 and K-R5 | [Guest dispatch](../../../user-std/kurafsd/src/rescue/password/guest.rs) and `verified_read` | The approved request runs against a different installation, slot digest or preview target. The fixed source device's generation alone cannot establish identity. |

The [version 1 messages](../../../crates/sumi-proto/src/rescue/password.rs)
are private to these services and clients. For an incompatible encoding
allocate new ordinals. Document the bounds, handle ownership, refusal and
cancellation at the codec. Add old-peer, truncation, extra-handle and
unexpected-reply cases where each is checked. Keep the ordinal inventory
in [protocol tests](../../../crates/sumi-proto/src/tests.rs) in sync.
An unrecognized reply must never allow a prompt or grant a read.

## Check the layers separately

```sh
cargo test --locked --offline -p sumi-kurafs-serve --lib a_public_check
cargo test --locked --offline -p sumi-proto --lib -- ordinals rescue::
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue::
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p accountd --bin accountd --bin account-check
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p rescue --lib
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p tools --bin kura the_recovery_console
```

Require each filter to select tests. The public cases compare complete
reply fields. The mounted cases include a synthetic private verdict.
Also run the verifier and client tests because the synthetic verdict
skips both the actual password check and the terminal.

When changing the group parser, keep the [verifier tests](../../../user-std/accountd/src/recovery/tests.rs)
and trial compatibility checks together. A record can fit the byte
budget yet exceed 65,536 memberships. Require rejection before the
parser allocates a string for every member. A comment line contributes
no members.

On the authorized development Mac, run the focused entry cases one at a
time with the [guest prerequisites](../../../README.md).

```sh
cargo xtask kura-boot graphical-recovery --arch x86_64
cargo xtask kura-boot graphical-recovery --arch aarch64
```

The [runner](../../../xtask/src/kura_boot.rs) checks admission, visible
console handoff and source bytes. A pass here covers entry only. Follow
[S01 and S02](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#additional-acceptance-cases)
for the remaining cases. In a separate disposable session, compare the
[menu](../../users/kurafs/independent-recovery.md) with the
[shell](../../developers/kurafs/independent-recovery.md). Check a clean
and a damaged source. Cancel a prompt, deny a non-administrator, require
separate prompts for list and preview, and repeat after rescan. Repeat
with a missing verifier and with an incomplete account save. Keep public
inspection available when storage permits. Record source bytes before
and after and require zero attempted writes and flushes at admission
and close. A refused write is a failure even if the bytes match.

## Test the second disk

Start with the [service tests](../../../user-std/kurafsd/src/rescue/tests/copying.rs).
Change just the device after review, including when every file was
already verified. A removed disk must never produce a successful copy.
In the [owner test](../../../user-std/kurafsd/src/rescue/tests/owner_tests.rs),
check the two separate proofs, the privacy bit and the owner and group
of a new Kura folder. Reopening the disk catches directory permissions
that a comparison of file contents would miss.

```sh
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue::tests::copying rescue::tests::owner_tests export::wire::damage
cargo test --locked --offline -p sumi-kurafs-serve --test export -- recovery_checks_cuts
cargo build --locked --offline -p sumi-kurafs-serve --example export_disks
```

Use the [fixture builder](../../../crates/sumi-kurafs-serve/examples/export_disks.rs)
only with a disposable `graphical-recovery` boot. Set `boot` to the
directory printed by that case. The following example makes a new
directory under the repository's build directory. It assumes the
default Cargo target directory. If you set `CARGO_TARGET_DIR`, supply
an absolute path so the example can find the tool after changing
directories.

```sh
tool="${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/export_disks"
work=$(mktemp -d "$PWD/target/export.XXXXXXXX")
cp "$boot/disk.img" "$work/disk.img"
(cd "$work" && "$tool" prepare-damaged)
```

Keep the boot's firmware, ESP and console configuration. On a
disposable copy of that launch use `source.img` for disk 0 and
`fat.img` for disk 1. Follow [the second disk wiring](../../../xtask/src/qemu.rs)
at PCI slot 8. Choose **Recover files to another disk**, public
`/pool/etc/sample` and an empty destination path. Press **B** for best
effort. Expect `0..131072` unreadable in `photo` before approving.
Shut down through the menu. Only then run the independent reader.

```sh
(cd "$work" && "$tool" check-fat partial)
```

The reader requires a healthy `guide.txt`, no `excluded` file and
the partial file and its damage report. It checks every zero in the
first extent and every original byte in the second. Repeat with a
fresh directory, `kura.img` and `check-kura partial`. For a clean
private run use `prepare`, select the synthetic `shelltest` home and
use `check-kura private` or `check-fat private`. Supply credentials
only at the hidden prompts. See the [recorded guest checks](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7c-export-checks)
for the scope of each run.

## Follow a confirmed change

Reproduce the 7D failure with the [wrapped-ring fixture](../../../crates/sumi-kurafs/src/pool/recovery/tests.rs).
It grants temporary membership at 63 between two byte-identical
account records at 62 and 64. If slots are removed in physical order
and flushed together, a cut can select 63. Keep the newest copies
until both rings have been checked. Cover the sole timed copy and a
stale twin that could count again. Check K1 and K-L3 before changing
`drop_newer`.

```sh
cargo test --locked --offline -p sumi-kurafs --lib -- pool::recovery:: pool::rewind:: pool::compat::
cargo test --locked --offline -p sumi-blk --lib -- a_writer_is_exclusive
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue::tests::source
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p rescue --lib -- change::
```

Trace the following boundaries when changing an action.

1. [Menu](../../../user-std/rescue/src/change.rs) and [protocol](../../../crates/sumi-proto/src/kura/rescue/action.rs).
   Keep Cancel first. Reject an incomplete review, wrong phrase or
   stale reply. A matched denial must keep access locked. A missing
   final reply must retire the view without another submission.
2. [Service](../../../user-std/kurafsd/src/rescue/actions.rs).
   Change a principal, deadline, ticket or source between proofs.
   A refusal before the transition must leave the target read-only.
   Also change the physical disk after approval. The exclusive open
   may succeed, but a failed identity check must prevent every write.
   The [dispatcher](../../../user-std/kurafsd/src/conn.rs)
   defers a confirmed transition until the [serving loop](../../../user-std/kurafsd/src/serve.rs)
   can retire the mount. A reader still draining must prevent the
   write open even after the operator has confirmed.
3. [Publication](../../../crates/sumi-kurafs/src/pool/recovery.rs).
   Validate the selected device, both GPTs, retained slots and
   installation under exclusion. Simulate an acknowledged write
   that leaves old bytes. A new read-only open must detect disagreement
   and withhold success. Check that the proof cannot be spent again.

See the [guest exercise](../../engineering/kurafs/independent-recovery.md#exercise-a-source-action)
for the driver and independent disk checks.

## Change the preserving reinstall path

Begin at [the image writer](../../../xtask/src/install.rs). The real
desktop build exceeded the one-transaction allocation limit even when
a small synthetic image succeeded. Keep the final manifest out of every
intermediate root. Run the desktop-sized readback before changing the
payload writer or pin. The [reader](../../../user-std/kurafsd/src/rescue/install.rs)
must reject a different build, even on a valid Kura pool.

```sh
cargo test --locked --offline -p xtask --lib -- install:: kura::refresh_tests:: kura::system_tests::
cargo test --locked --offline -p sumi-kurafs --lib -- pool::recovery::reinstall::
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue::tests::source:: system::
```

Change the fake drive's generation between Review and Apply with the
bytes held constant. Require refusal before retiring the target.
Exercise loss during each publication phase too. Check that the old
default never changes, no partial candidate appears and the write set
leaves protected reserves intact. For login changes trace the served
trial from [the latch](../../../crates/sumi-proto/src/storage/latch.rs)
through init, logind and the greeter. A consumed attempt alone must
not select the notice. Repeat the [guest procedure](../../engineering/kurafs/independent-recovery.md#verify-a-preserving-reinstall)
on both architectures before the Full review.

## Change blank installation or setup

A disk with no readable partition table can still contain files.
Before changing the [installer](../../../crates/sumi-kurafs/src/pool/recovery/blank.rs),
put a nonzero byte at the end of a synthetic disk. Run the same case
with a read fault there. Count attempted writes and flushes on both
sides of confirmation. A refusal with even one attempt is a failure.

Follow the attachment from [xtask](../../../xtask/src/qemu.rs)
through [the driver](../../../crates/sumi-blk/src/lib.rs) and
[the service](../../../user-std/kurafsd/src/rescue/blank.rs). The
menu receives a service connection from `rescued` only on console 1.
Keep the shell out of this path. Change the
[wire definitions](../../../crates/sumi-proto/src/kura/rescue/blank.rs)
and both endpoints together. Preserve refusal by earlier peers and
review [the publication guard](../../internals/kurafs/independent-recovery.md)
before changing GPT recognition. A single valid GPT header must never
allow a pending disk to boot.

```sh
cargo test --locked --offline -p sumi-kurafs --lib -- gpt pool::recovery::
cargo test --locked --offline -p xtask --lib a_prepared_unpublished_installation_is_never_refreshed_or_replaced
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue::blank blk:: report::
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p rescue -p rescued --lib
```

To reproduce the first-save failure, interrupt the synthetic
[account store](../../../user-std/accountd/src/store.rs) after the
marker, then remove both the staged and final versions of a required
file. The marker must survive a failed start. A restart must neither
prompt for another administrator nor accept login before provisioning.
Check password sizes in bytes at the input boundary as well as in
the service. A trailing carriage return at end of file counts toward
the limit unless a line feed follows.

```sh
cargo test --locked --offline -p sumi-accounts --lib
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p accountd --bin accountd
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p logind -p tools --lib
```

Repeat the [disposable guest checks](../../engineering/kurafs/independent-recovery.md)
for both architectures. Test the read-only device flag at the driver,
in addition to a service forced into read-only mode. An exclusive
open can still be write protected. Account setup must stay closed.

For console input changes, exercise `the_first_boot_scripts_take_only_their_own_logs`
in `xtask`. Delay the setup reply and give a different console the first
ready event. An early name must fail the replay. Use
`the_first_question_after_a_pause_is_logged_after_the_flush` and
`prompts_and_echo` in `logind` to check the event order.

For export requests, test the status and full encoded size before the
message reaches `kurafsd`. In `export_requests_enforce_both_byte_limits_and_a_clean_status`
the standalone legacy plan fits 1,044 bytes. Selection must fit 1,024
bytes including its header. Also exercise an invalid destination folder
directly at the planner. A live holder confirming again must receive
`Order` and keep the original deadline. Before copy review,
a competing connection with valid confirmation receives `Busy`. While
copy state is active, every `Admit` receives `Order`.
See K-E3 in the [invariants](../../invariants.md#16-kura-phase-10).

## Prepare the review

Record the build, target, fixture, exact commands, results, denied
cases and gaps. Exclude credentials and private names from evidence.
Update the affected guides, examples and figures. The [repository
workflow](../../../AGENTS.md) requires Full review for changes to
storage recovery, authority, boot or shared protocol. Obtain independent
verification and separate specification and quality passes on the
exact candidate. Full suites, long runs and execution on the separate
test machine remain outside the focused development checks.

See [Add a KuraFS qualification case](qualification.md) for the manual case runner.
