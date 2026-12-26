---
title: Measure retention and approval holds
description: Reproduce S06 with simulated clocks and two consoles on a disposable disk.
audience: engineering
subsystem: kurafs
topic: space-and-alerts
status: current
order: 60
verified_at: "51f55d2891c097a5fd9eba06ec61fd8aff75888a"
sources:
  - docs/invariants.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md
  - crates/sumi-kurafs/src/tests/alloc.rs
  - crates/sumi-kurafs/src/tests/snapshot.rs
  - crates/sumi-kurafs/src/tests/space.rs
  - crates/sumi-kurafs-serve/src/tests/policy.rs
  - crates/sumi-kurafs-serve/src/health/tests/loss.rs
  - crates/sumi-kurafs-serve/tests/export/kura.rs
  - xtask/src/kura.rs
  - xtask/src/main.rs
  - user-std/kurafsd/src/alert/tests/hold.rs
  - user-std/kurafsd/src/maintenance/dispatch/tests/hold.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions.rs
---

# Measure retention and approval holds

A host clock can measure a pause to the nanosecond. A real console
can show whether a waiting user gets a warning. Use both for S06.
Record the source revision, changes, host and target, compiler and
QEMU versions, commands, firmware, initial disk and module digests,
and results in an isolated run directory. The Stage 7G development
checks used an Apple silicon Mac, Rust 1.98.1 and QEMU 11.1.4 with
TCG, four CPUs and 512 MiB per guest.

## Decide the verdict before starting

- Fail on a false retention explanation, changed retry count or
  extra early release on an ordinary pool. Compare roots and data
  from identical starting images.
- Measure the union of deferred intervals in **every** sliding
  240-second window. Fail above 120 seconds or without resumed scrub
  progress. For this trace all transitions are on whole seconds.
  Between consecutive window boundaries the overlap varies linearly,
  so testing each whole second also bounds the interior.
- Count disk reads, writes and flushes across all simulated handles.
  Known alert dispatch and held background attempts must each give
  zero for all three. Check the recipient, sequence and payload too.
- Require the warning while the first request is still pending, and
  rejection of a stale approval on a separate clean image. Record a
  missed overlap as inconclusive. A guest screenshot cannot establish
  I/O counts, the rolling bound or cross-account isolation.

## Run the focused host checks

From the repository root with dependencies available locally, use a
private build directory. Keep the output of each command.

```sh
umask 077
export CARGO_TARGET_DIR="$(mktemp -d)"
cargo test --locked --offline -p sumi-kurafs --lib -- only_usable_rewind_blocks_count_toward_a_diagnosis rewind_diagnosis_is_specific_to_one_refused_write a_named_snapshot_is_not_rewind_room
cargo test --locked --offline -p sumi-kurafs-serve --lib -- a_full_pool_answers_no_space_and_recovers a_held_acknowledgement_does_not_force_an_unrelated_foreground_commit
cargo test --locked --offline -p sumi-kurafs-serve --test export -- only_the_export_destination_shortens_history_under_cross_kind_pressure
cargo test --locked --offline -p xtask --lib sync_retries_when_full
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- maintenance::dispatch::tests::hold alert::tests::hold
cargo build --locked --offline -p sumi-kurafs-serve --example recovery_actions
```

To inspect counters, repeat the daemon command with `--nocapture
--test-threads=1` after the standalone `--`. In the 7G run the
1,200-second trace reached 120 seconds and resumed seven times.
The held paths measured 0/0/0. After release the acknowledgement
measured 20/8/2 and scrub 36/0/0. Those latter numbers depend on the
fixture. The ordinary 32 MiB single-copy pool retained the old root
through three refusals. The doubled profile recovered on attempt
three. Compare [the baseline](../../superpowers/plans/2026-12-21-sumi-s2-baseline.md#full-pools).

## Observe two consoles

**Only use disposable test disks.** Start in the repository with
the toolchain and firmware from the
[guest procedure](independent-recovery.md#start-a-disposable-guest).
Run `cargo xtask kura-boot normal-firstboot --arch x86_64` and repeat
with `--arch aarch64`. Wait for a pass and process exit before copying
anything. Set `kit` to the directory printed for the matching target.
Use a fresh private directory for each observation.

```sh
work=$(mktemp -d)
cp -R "$kit/esp" "$work/esp"
cp "$kit/ovmf-vars.fd" "$work/ovmf-vars.fd"
cp "$kit/disk.img" "$work/disk.img"
(cd "$work" && "$CARGO_TARGET_DIR/debug/examples/recovery_actions" prepare alert)
```

The fixture creates a private sample, damages one data block and
checks the failure on reopen. Boot `source.img` as the sole storage
disk using the kit's ordinary ESP copy, private variables and
[manual controls](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#public-browsing-in-the-guest).
Keep the original kit offline. Skip any refresh. Log in to consoles
1 and 2 as the same synthetic `carol` from the launcher. Wait for
each prompt. Keep credentials and monitor input out of reports.

1. On console 1 run `kura status` and `kura usage`. Require healthy
   status before accessing the file.
2. On console 2 run `sleep 10 && cat sample`. Immediately switch back
   with Ctrl+Alt+F1 and run `kura status --details`. Leave the approval
   unanswered. Record the action and revision.
3. After the read, return with Ctrl+Alt+F2. Require the device error
   and `Kura: Storage degraded` before the next prompt. Return to the
   same approval on console 1. Cancel with Esc and confirm degraded
   status. See the [console captures](../../users/kurafs/space-and-alerts.md).
4. Repeat on a fresh copy. Replace the fixture command with
   `cp "$work/disk.img" "$work/source.img"` and the delayed command
   with `sleep 10 && echo saved > change`. After the second prompt
   returns, allow the save to commit, then approve on console 1.
   Require `BUSY` without a second password request and `saved` from
   `cat change`. Require healthy status.

Stop each guest even on failure. Check serial output for panics and
secret disclosure. Retain sanitized output, timestamps and the two
approval views. Compare the stopped kit digest with the initial value.
Discard only your private scratch copies after archiving evidence.
Restore the previous build environment before another run. The
[qualification record](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md)
distinguishes these observations from a full run.

[All KuraFS topics](../../subsystems/kurafs/README.md)
