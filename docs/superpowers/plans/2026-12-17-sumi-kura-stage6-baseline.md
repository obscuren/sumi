# Stage 6A · Short host baseline

17 December 2026 · [Qualification](2026-12-17-sumi-kura-stage6-qualification.md)
C03, C04 and C06 development sample. The engine is `9de0dcec` with the
new example and test-only simulator instrumentation. Host rustc 1.98.1
(48a229cea), aarch64-apple-darwin, dev profile. No emulator or guest.
Run from the worktree root on macOS.

```sh
cargo build --locked --offline -p sumi-kurafs --example stage6_baseline
/usr/bin/time -l target/debug/examples/stage6_baseline
cargo test --locked --offline -p sumi-kurafs --lib -- sim::instrumentation stale_but_clean_root_fails_the_acknowledgement_model
```

Each row formats a fresh 64 MiB SimDisk, creates 16 files, commits,
writes four sequential 128 KiB units to the first file and commits.
Reopen writable with a fresh engine cache, check all 16 names and compare
every byte. The simulator retains the disk in process memory throughout.
Times in nanoseconds include simulator costs.

```csv
sample,disk_bytes,seed,files,payload_bytes,create_commit_ns,write_commit_ns,mount_ns,mount_read_bytes,lookup_ns,read_ns
1,67108864,6,16,524288,264334,1456667,716208,741376,86041,746625
2,67108864,6,16,524288,229250,1300958,669084,741376,78125,745625
3,67108864,6,16,524288,214584,1284542,626625,741376,77666,743458
```

Maximum resident set was 74,268,672 bytes including SimDisk. All four
focused tests passed. The negative control rejects a clean root older
than acknowledged state. The attempted I/O trace includes refusals while
replay excludes them. Device substitution and two cuts after failed flushes
use synthetic images.

For paired comparisons keep this workload and host profile fixed. Compare
per-operation distributions across fresh runs. Measure foreground request
latency under matched idle and scrub runs with maintenance queue depth
once the scheduler exists. No scheduler queue exists in this engine sample.
The short run cannot set enforceable budgets or qualify scale. Full paired
measurements and extended campaigns remain held until owner authorization.
