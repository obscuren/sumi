# S2 stabilisation baseline

21 December 2026 · `main` at `cb8c56a9a4cbe1dbe2ee040503e1d9398edeed3c`

All seven host failures in the [Stage 7 handoff](2026-12-17-sumi-kura-stage6-plan.md#moved-to-stage-7)
reproduced. These focused runs establish where each test stopped. They do
not identify the introducing revision or establish whether the defect is in
the implementation, the fixture or the expectation.

## Host results

| Test | First failure | What to check in S3 |
| --- | --- | --- |
| `commits_draw_below_the_margin` | `space.rs:37` rejected a read-write reopen with tree damage at address 0. | Check the hand-built allocation state against current open checks. |
| `a_bad_volume_id_counter_is_named_by_the_check` | `volume.rs:27` rejected a read-write reopen with the same diagnostic. | Check when a malformed counter in an older root should be reported. |
| `service_wipes_do_not_cross_the_saved_volume_boundary` | `snapshot.rs:182` counted four targets, expected three. | Check the copy policy. The test stopped before unlink or wipe. |
| `list_splits_shared_subtrees_and_sparse_rewrites` | `snapshot.rs:674` returned `NoSpace` during a sparse rewrite after saving. | Check fixture capacity and reservations before testing the list. |
| `a_full_pool_answers_no_space_and_recovers` | `policy.rs:236` returned `NO_SPACE` (−108) on attempt three after unlink, expected a 1 MiB write. | Trace block release and allocation by kind. See [owner question A10](2026-12-20-kurafs-open-questions.md). |
| `sync_retries_when_full` | `xtask/src/kura.rs:2845` returned `NoSpace` for `share/big1` on the second system sync. | Compare space available before and after the retry. |
| `command_help_has_sections_and_fits_the_console` | `args.rs:186` could not match the label `set copies=1\|2 VOLUME` and description on one line. | Check help wrapping and the single-line expectation. The width check had already passed for Kura. |

## Reproduce

Run from the repository root on Apple Silicon, macOS 27.0.1, Rust and Cargo
1.98.1. Use a fresh output directory for each comparison. Run commands
individually so a failed group does not skip the next one.

```sh
export CARGO_TARGET_DIR="$PWD/target/s2-cb8c56a9/build"
cargo test -p sumi-kurafs --lib -- list_splits_shared_subtrees_and_sparse_rewrites service_wipes_do_not_cross_the_saved_volume_boundary commits_draw_below_the_margin a_bad_volume_id_counter_is_named_by_the_check
cargo test -p sumi-kurafs-serve --lib a_full_pool_answers_no_space_and_recovers
cargo test -p xtask --lib sync_retries_when_full
cargo test --manifest-path user-std/Cargo.toml -p sumi-args --test args command_help_has_sections_and_fits_the_console
unset CARGO_TARGET_DIR
cargo xtask doctor --arch aarch64
cargo xtask doctor --arch x86_64
```

The four test commands exited 101 with 4, 1, 1 and 1 failures respectively.
For a clean repeat all seven named tests must run and pass. Keep stdout and
stderr per command. The first run used `target/s2-cb8c56a9/` for local logs
and the temporary image left by the failed sync. No personal pool was used.

## Guest evidence still needed

Both doctor commands exited 0 and selected QEMU 11.1.4 with EDK2.
Neither architecture booted in S2. Repeat `normal-nopool`, `graphical-nopool`
and `login-persist` after the 6G-R fixes. Also cover `normal-noaccounts`,
`normal-firstboot`, `normal-firstboot-cut`, `rescue-export` and
`rescue-export-pool` on disposable disks. Full guest suites and extended
campaigns remain subject to the [qualification hold](2026-12-17-sumi-kura-stage6-qualification.md).

## S3 follow-up

The table above records the original failures on `cb8c56a9`. The following
results are from the working tree based on that revision.

- The wipe test checks two service data copies in revision 6 and one in
  the legacy format, plus two distinct root blocks in both. It now reaches
  the zeroing and saved-file checks.
- The sparse rewrite test uses a 64 MiB pool so the saved version and the
  original rewrite batches fit. The shared 32 MiB recovery fixture is unchanged.
- The margin test records pending releases for its artificial allocations.
  Unaccounted blocks prevented a writable reopen before the test could
  exercise the freeing reserve.
- The malformed counter test checks revision 6 refusal of a writable open
  without writes and verifies the diagnosis on a read-only view. Legacy
  fixtures still require a writable reopen.
- Shorter descriptions for `kura set` and `kura protect` keep each command
  on one line. The console width and help assertions are unchanged.

All four library cases passed with the default features and with
`--no-default-features` before `--lib` in the first command above.
All nine `sumi-args` tests and all 42 `tools --bin kura` tests passed.

### Full pools

The original workloads still encounter `NoSpace`. On ordinary pools,
space held by one kind of block can prevent allocation of another kind.
Only export destinations opt into shortening history in that situation.
[A10](2026-12-20-kurafs-open-questions.md) was open at measurement.
[Stage 7 decision D09](../specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
subsequently retained this policy.

- In the original 32 MiB single-copy pool, the root before unlink survives
  three failed writes. After 64 simulated commits 30 seconds apart the
  write succeeds and the bytes read back. With two copies, pending blocks
  of the needed kind trigger early release and the third attempt succeeds.
- On the original 40 MiB image, each of six files uses one tenth of the
  usable space. Five sync attempts each publish one replacement before
  running out of space. The test verifies the intermediate contents and
  advances normal retention between attempts. The sixth finishes the set.
  At one eleventh per file, all six replacements fit within one sync with
  internal retries.

The four S2 filters now select nine tests. All nine passed, including
both original pressure workloads and the two complementary cases.
The wider service policy suite passed all 16 tests. No storage code or
retention settings changed. Guest qualification remains pending.
