# Phase 9.10 — Desktop integration and release evidence

[Master plan](../plans/2026-12-14-sumi-phase9-desktop-master.md) ·
[Implementation plan](../plans/2026-12-15-sumi-phase9_10-desktop-release.md) ·
[Graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md) ·
[Lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)

## 1. Decision and scope

Answer two questions independently. Can the current branch reproduce a
complete desktop session on a disposable disk? Can the normal Sumi image
start that desktop with durable identities and recover after failures?
Record a pass only for a path actually executed. Keep the release decision
open whenever a mandatory boundary lacks evidence. This review does not
change any 9.1 permission, the ABI, the meaning of an application or the
list of Phase 10 programs.

The authenticated image must run the real boot, login, display and
desktop services, the verified Suzuri.app, Fude and each shell role.
It contains test users and a public C source file. The editor, reader,
helper, tiler, gallery, fake issuer and injected stalls belong on separate
acceptance images. The normal image must gain none of them. A session
cannot acquire privileges by discovering its test environment.

## 2. Repeatable evidence

The acceptance unit is one immutable source snapshot, toolchain,
machine configuration, image, disk history and guest transcript. Run
host checks, the automatic multi-boot tests and the normal kernel suite
from that snapshot. Reuse a disk only where a case exercises persistence.
Use bounded waits on actual state transitions. A timeout, missing signal,
unexpected service death or contradictory capture fails the case. Never
record credentials, clipboard contents, document contents or restore
payloads in diagnostics. Store only public example screenshots locally.

For every G1–G12 and L1–L11 row identify the tested path, named check
and remaining evidence. A host model, a guest with injected authority,
a guest with a real session and a normal boot answer different questions.
Attribute a result to the narrowest applicable path. Do not waive a failed
row because a separate layer passes.

## 3. Resource and failure contract

Exercise a series of independent terminal starts, workspace transfers,
snaps, restores and exits on a live authenticated seat. Check recovery
after refused growth, input interruption and desktop loss. Sample after
warm-up and drain. Compare the same job, screen size and shell population.
Account for retained caches separately. A surviving terminal must still
accept keyboard input. Require zero frames, kernel bytes, processes and
threads on final job drain. Preserve the five console slots and the
existing whole-machine margin.

A failed state write must preserve the last committed checkpoint up
to publication and must never manufacture an approval. A failure after
rename makes durability uncertain. Test a new read rather than retrying
an operation with user-visible effects. Use a disposable store for
fault injection. Never fill a host filesystem or overwrite a working
installation. Distinguish an injected host write error from Kura pool
exhaustion in a guest.

Protected input always belongs to dispd. Windowd cannot paint on a
protected screen or replay old input. Revocation must reach the current
live object. Review the system image inventory, namespace derivation,
proof of process identity, serial arithmetic, queued work, attachment
lifetimes and response to protocol errors. Keep launch channels out of
ordinary child processes. Recheck storage and desktop changes together
before enabling a new namespace.

## 4. Measurement

On both single-output sizes use the existing 9.2 benchmark. Compare the
same damaged cursor, 480×300 and 800×600 cases with the historical data.
Report the full copy control separately. Use the guest monotonic clock,
four warmup frames and 60 completions, median and p95. Measure bytes
submitted, idle redraws, response to real input, sampled job use and
recovery. Presentation acknowledgement is a software measurement.
The physical panel, scanout and host scheduling can add latency.

Keep the engineering goals of zero idle repaint on a static scene, 60
cursor copies per second, 30 moves per second and p95 below 50 ms for
normal damage. Investigate missed targets and material changes under a
matched load. Inspect visual differences against the approved mockups
with live content, display size and protected state in mind. Record
unmeasured quantities explicitly.

## 5. Release boundary

Require verified system and application code, isolated raw devices,
private service storage, failure recovery and current storage APIs on
the actual integrated branch. A successful alternative boot cannot
substitute for these checks. If an external dependency has yet to land,
leave normal startup unchanged and list the exact blocked work,
consequence, owner and required rerun. Do not silently downgrade a
release gate into a future enhancement. Phase 10 can build against
documented stable subsets independently.
