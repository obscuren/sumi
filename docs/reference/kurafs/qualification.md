---
title: kura-qualify
description: Command syntax, batch records and limits of the KuraFS evidence tools.
audience: reference
subsystem: kurafs
topic: qualification
status: current
order: 70
verified_at: "531017063cd468ed471591e28d43b2c7c45ee731"
sources:
  - Cargo.lock
  - xtask/Cargo.toml
  - xtask/src/kura_boot.rs
  - xtask/src/main.rs
  - xtask/src/qemu.rs
  - xtask/src/runner.rs
  - crates/sumi-kurafs/examples/qualification.rs
  - crates/sumi-kurafs/examples/qualification/endurance.rs
  - crates/sumi-kurafs/examples/qualification/faults.rs
  - crates/sumi-kurafs/examples/qualification_pairs.rs
  - xtask/src/runner/qualification.rs
  - xtask/src/runner/qualification/boot.rs
  - xtask/src/runner/qualification/cases.rs
  - xtask/src/runner/qualification/journal.rs
  - xtask/src/runner/qualification/preflight.rs
  - xtask/src/runner/qualification/outputs.rs
  - xtask/src/arm_boot.rs
  - xtask/src/gpu.rs
  - xtask/src/std_toolchain.rs
  - xtask/src/timezone.rs
  - xtask/src/runner/qualification/tests.rs
  - docs/superpowers/plans/2026-12-17-sumi-kura-stage6-qualification.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-evidence.md
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-design.md
---

# kura-qualify

`cargo xtask kura-qualify` records KuraFS development observations.
This entry describes the Stage 7H host tool, schema 1, under
[D22, D23 and D35](../../superpowers/specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions).
It makes no change to the guest API or on-disk format.

## Commands

```text
cargo xtask kura-qualify list
cargo xtask kura-qualify preflight CASE... [AUTH]
cargo xtask kura-qualify run LABEL CASE... [AUTH]
cargo xtask kura-qualify resume LABEL CASE... [AUTH]
cargo xtask kura-qualify report LABEL
```

- `list` prints exact names, related matrix IDs, holds and required lanes.
  A `CASE` is one listed `host/NAME`, `x86_64/NAME` or `aarch64/NAME`.
  Provide at least one, in order, without duplicates. There is no wildcard,
  suite, disk argument or selectable GPU. Use the architecture in the name.
- `LABEL` is one ASCII component matching `[a-z][a-z0-9-]{0,31}`.
  The output directory is `target/kura-qualification/LABEL/`.
- `preflight` checks inputs and available capacity for the selection.
  It can use temporary storage to resolve the patched compiler and
  standard-library inputs. It creates no batch. `run` requires a new label. The first failed or
  interrupted case stops the batch. `resume` requires the same ordered
  selection and matching recorded inputs, even for a completed batch.
  It resumes at the first missing success with fresh fixtures.
- `report` reads one inactive batch. It verifies the recorded history,
  lists attempts and shows all open or held lanes. It runs no tests.
  A zero exit means the command succeeded. A report containing failures
  can exit zero. No command issues a qualification verdict.
- An unknown case, missing input, busy label, invalid record, failed
  check or changed input on resume yields a nonzero exit. Preserve the
  directory. Use a new label after an input change.

**All long runs are held.** Omit `AUTH` for focused cases. For a held
case only, `AUTH` means `--authorized-on-separate-machine SCOPE`, where
`SCOPE` is the exact suffix of the single selected `host/` case.
The flag records the operator's assertion. It cannot grant permission or
prove machine identity. Each scope requires separate owner authorization
and a clean committed checkout on the separate test machine.

| Scope | Fixed host workload |
| --- | --- |
| `faults` | 100,000 damaged images and 10,000 seeded crash sequences |
| `endurance-24h` | At least 86,400 continuous seconds |
| `endurance-72h` | Optional separate minimum of 259,200 continuous seconds |

The smoke rehearsal has four images, four sequences and two activity
cycles. It uses seed 7007. It supplies no credit toward those minima.

## Evidence layout

The batch directory and each `attempt-N/` are private. Attempts start
at 1. `batch.yml` contains schema, label, creation time, inputs, case
IDs and optional scope. Inputs include the revision, Git tree, staged
flag and tool, platform, environment and applicable fixture identities.
These include a digest of the resolved host time zone for profiles
using the shipped console configuration.
The manifest is locked during use.

`trace.log` records the batch digest, case, attempt, start time and
reproducer. Guest records add the disposable directory name, planned
step kinds, CPU, accelerator and independent SHA-256 image digests
around each launch. Before starting QEMU the runner requires the CPU
and accelerator pair selected at preflight, either `host` with `hvf`
or `max` with `tcg,thread=multi`. Both export scripts require before
and stopped hashes for `export.img`. Those hashes must match for
`rescue-export-pool`. The `rescue-export` script resizes the target.
`result.yml` binds the manifest digest, attempt, case, start time,
elapsed milliseconds, command, expected and observed result, pass
boolean and BLAKE3 log digest. Times ending in `_ns` are unsigned
nanoseconds since the Unix epoch. Durations use a monotonic clock.
Each YAML header contains a BLAKE3 checksum of the following bytes.
A missing receipt means incomplete. A corrupt receipt stops validation.
These checks detect accidental mixing in a trusted checkout. They do
not authenticate a rewritten archive.

## qualification_pairs

The offline `sumi-kurafs` example takes no arguments. Supply 2 or more
ordered pairs on standard input, at most 4 MiB total and 1 KiB per
line. Use single spaces and a literal pipe.

```text
pair arm commit tree seed ns | metric lane host profile emulator cpus memory_MiB occupied_bytes cache fixture workload payload_bytes
```

Pairs start at 1. Use canonical unsigned decimal 64-bit values, positive
times, CPU count and memory. Match seeds within a pair and all twelve
controls across the report. Commits and trees are full lowercase Git
IDs. The [analyzer](../../../crates/sumi-kurafs/examples/qualification_pairs.rs)
pins the two Stage 5 build identities. Lanes are `host` with `native`,
or `x86_64` and `aarch64` with an emulator ID. Other control labels are
1–64 ASCII letters, digits, dots, underscores or hyphens, beginning
with a letter or digit.

| Metric | First arm | Second arm | Payload in bytes |
| --- | --- | --- | --- |
| `read`, `write` | `stage5` | `single` | Positive |
| `metadata`, `mount` | `stage5` | `single` | 0 |
| `duplicate-write` | `stage5` | `duplicate` | Positive |
| `foreground` | `idle` | `scrub` | 0 |

Use the same candidate for both foreground arms. Invalid samples or
extra arguments fail without a partial analysis. A valid report includes
raw pairs, median, nearest-rank p95, range and changes relative to the
first arm. See [the engineering procedure](../../engineering/kurafs/qualification.md)
for interpretation and evidence retention.

[All KuraFS topics](../../subsystems/kurafs/README.md)
