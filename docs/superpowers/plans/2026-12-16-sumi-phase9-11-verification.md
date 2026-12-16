# Phase 9.11 desktop verification, 16 December 2026

[Plan](2026-12-16-sumi-phase9-11-desktop-plan.md) ·
[Design](../specs/2026-12-16-sumi-phase9-11-desktop-design.md) ·
[Operator guide](../../desktop.md)

## Scope and reproducibility

Development results on `codex/phase9-11`, changes following `e081f74f`.
These runs span implementation iterations. They do not qualify a frozen
release tree. The GPU tip observed was `28fd1fa0`. The KuraFS integration
tip was `d1956ede` and the separate review reached `1ce004d4`. No branch
was merged. Reconcile QEMU, image profiles, seat budgets, protocol and
storage changes with their owners before a combined run. Stage 6 recovery
remains blocked. Keep graphical release pending.

Use both `aarch64` and `x86_64` for ARCH. QEMU TCG, four virtual CPUs,
1280×800 desktop fixtures, disposable test accounts and disks. The
desktop, application and editor commands select 8192 MiB by default.
Power and shutdown keep their own fixture profiles. No personal pool or
owner credentials were used. Raw logs remain local in `target/a5`.

```sh
cargo xtask applications-check --arch ARCH
cargo xtask editor-check --arch ARCH
cargo xtask desktop --headless --timeout 220 --arch ARCH
cargo xtask desktop --login --headless --timeout 220 --arch ARCH
cargo xtask desktop --terminal --headless --timeout 220 --arch ARCH
cargo xtask desktop --faults --headless --timeout 220 --arch ARCH
cargo xtask desktop --control --headless --timeout 150 --arch ARCH
cargo xtask desktop-power --arch ARCH
cargo xtask shutdown-boot --arch ARCH
```

| Check | Arm log | x86 log | Observed |
| --- | --- | --- | --- |
| Installed Rust and dynamic C | final-arm | final-x | Pass through Fude and Launcher |
| Typed action, reset, admin install and removal | admin-arm | admin-x | Pass, including explicit origin after a duplicate |
| Edit, watches, external file and copied bytes | copy-arm | copy-x | Pass on a fresh disk and read-only remount |
| Edit logout, restore and saved bytes | restore-arm | restore-x | Pass, job empty then fresh terminals and Edit after login |
| Suzuri copy to Edit, save, logout and restore | checked-arm | checked-x | Pass including exact remounted bytes |
| Desktop | desktop-arm | desktop-x2 | Pass including policy, shell and redraw samples |
| Login | login-arm2 | login-x2 | Pass including five text logins, switching, remount and pressure |
| Terminal | terminal-arm | terminal-x | Pass including direct siblings, draft and drain |
| Faults | faults-arm | faults-x2 | Pass including wedged reader, compositor and display service restarts |
| Control | control-arm | control-x | Pass with the desktop disabled |
| Power | power-arm | power-x | Pass |
| Shutdown | shutdown-arm | shutdown-x | Pass including cancellation. Two x86 account checks took 972 and 1295 ms, over the 800 ms warning and below the 2000 ms bound |

The host selection in `host-final.log` passed 840 tests across user-std,
Fude, PMM, xtask, the protocol and Edit. Strict Clippy passed for the
editor, affected desktop libraries, Fude and xtask. The default suite
skips the external SDK guest test. It passed on both targets in `sdk-repeat.log` using
`cargo test -p xtask --test cargo_sumi external_build_bundle_run -- --ignored`.
The full all-architecture OS suite and optional Doom assets were outside
this run.

The revised host suite in `reviewhost.log` passed 848 tests with the
same SDK exclusion. Strict Clippy passed again in `reviewlint.log` and
the host log. The added cases cover unavailable private storage, failed
verification and retry, pending consent, ambiguous removal, truncated
catalogues, initial New delivery and abandoned document starts. The
editor script also checks plain Fude launch and quit before opening an
external document.

## Evidence by milestone

**A5 and B.** The checker copies a scaffold-built Sketch bundle and C
source into the disposable disk outside both catalogue roots after image
assembly. Fude installs Sketch and compiles Glaze in Suzuri using TCC.
Both clients check launch, ready, open, close and termination order
(1, 2, 3, 4, 7, 8, 9, 10, 11, 12) against the direct client sequence.
A test-only broker option checks process success. Launch admission has
no sample-name exception. Fresh launches distinguish source, installed
generation, manifest and bound code. Suzuri retains its trusted bootstrap.
Host regressions cover interrupted install, ambiguous names, stale keys
and invalid rows exhausting the reply budget. The catalogue prioritises
valid results and reports truncation. Per-root scan limits still apply.
Each root can contain up to 256 bundle candidates in up to 1024
directory entries. Exceeding these bounds fails the scan so a partial
inventory cannot redirect a bare name.
The administrator test installs a second Sketch from a text console
after a protected password prompt. The terminal sees both origins, a
bare run fails, and removal of the running home copy allows a fresh
system launch. Fude discovers the declared integer action, receives
42 for 21 and resets geometry by installation identity. Still repeat
replacement and grant invalidation across two users and check persistent
associations. The first Arm action run raced an old terminal redraw.
The runner now waits for each distinct mapping count before opening
the next terminal. Both admin runs used these stricter assertions.

**C.** Both guests verified a high frame by allocation and access, VirtIO
block queues and headers above 4 GiB, and normal disk I/O. The expanded
profile admits five ordinary apps with independent root and transient
budgets. The measured workload used one root per client.

| Workload | Mapped | Handles | Pixels | Buffer pages | Copy pages |
| --- | ---: | ---: | ---: | ---: | ---: |
| Four terminals and Sketch | 5 | 20 | 1,347,200 | 1,319 | 310 |
| Five terminals | 5 | 20 | 1,584,000 | 1,550 | 310 |

The next launch failed at capacity. Closing one terminal allowed Glaze to
start. After the login stress run, lock used 1,754 frames on Arm and 1,820
on x86, below the 2,048-frame guard. The editor logout drained ordinary
surface counters to zero. Still exercise multiple roots from one
application, simultaneous transients and saturated event queues.

**D.** Missing permissions have bounded explanations. Revocation invalidates
pending reviews. The protected prompt and live overlay tests ran in the
desktop fixture. The installed-app policy ceiling covers geometry, desktop
and overlay. It does not expose the full D2 extension set. Test replacement
during real consent, denial across accounts and persistence failures.

**E.** [Sumi Edit](../../../apps/Edit/README.md) is a Rust std application.
The editor check types Rust, saves hello.rs twice, closes, opens a single
read-only external file with no path in the activation, and saves a private
copy. The remount checks exact bytes of both files. Save uses the existing
96 KiB atomic publication bound. Larger files up to 8 MiB are read-only.
The text exchange client is gesture-bound. The Suzuri selection
`suminine` was pasted into a Rust comment in Edit and verified on
remount. A host test rejects acknowledgement if the responder refuses
insertion. Still exercise two independently installed clients, rich transfer, failed moves, system picker, Open With, defaults,
multi-window editing, folder and project navigation, deferred termination
and slow storage. No project execution is enabled.

**F.** The launcher shows installation origin and diagnostics. Inspect a
row with secondary click, Menu or Shift+F10. A windowd test verifies inside
routing and outside cancellation. The protected UI and shell fixtures
passed on the boot display. The current editor uses a compact toolbar and
tabs. The mockup's folder sidebar, project diagnostics and additional
windows remain absent. Visual comparisons for mockups 01–10 and 13 are
still due on the combined GPU branch.

**G and H.** Restore requires both user preference and manifest opt-in.
It checks installation identity and current rights without prompting.
Only placements are saved. The editor test removes Edit from discovery,
opens the launcher, and moves the bundle back during search. The result
appears without a second search. Root watches invalidate the previous
choices. Nested edits need refresh and launch-time validation. Recheck
watch overflow and reconnection on a real service restart, changed display
geometry, interrupted state publication, revoked access, document
restoration and disk-full logout.

**I.** Service failure and console fallback ran on the boot display.
GPU hot loss, the integrated startup matrix and Stage 6 missing, degraded
and repaired pool boots require the corresponding integration revisions.

## J development comparison

Commit-to-FrameDone in guest microseconds for two sets of 32 callbacks,
using the same fixture as milestone 0. Both resize callbacks also arrived.
The samples were taken with concurrent test activity. Variance, especially
the slower x86 redraws, needs a quiet repeat before attribution. These
numbers do not measure key-to-paint latency.

| Guest and trace | 480×300 median / p95 | 632×768 median / p95 | Snap / restore |
| --- | ---: | ---: | ---: |
| Arm on | 28,828 / 33,181 | 80,530 / 93,690 | 108,283 / 34,201 |
| Arm off | 24,683 / 26,643 | 68,021 / 72,050 | 70,595 / 38,349 |
| x86 on | 35,836 / 37,544 | 109,829 / 113,626 | 115,832 / 56,487 |
| x86 off | 37,974 / 42,300 | 108,195 / 112,291 | 114,151 / 46,223 |

Baseline p95 for 632×768 with tracing enabled was 89,821 on Arm and
128,193 on x86. At 480×300 it was 30,731 and 22,668 respectively.
Keep startup, idle CPU, typing latency, resource peaks and a long mixed
session in the combined run.

A separate x86 repeat (`quiet-x.log`) passed without another guest
from this worktree during the measurement. With tracing enabled the
two median / p95 pairs were 38,759 / 44,539 and 100,658 / 113,642.
With tracing disabled they were 31,262 / 35,196 and 279,880 / 420,207.
The slowdown remains open. Host contention from outside this checkout
was uncontrolled.

The x86 512 MiB comparison in `review-low-x.log` passed. Tracing on
gave 32,805 / 34,496 and 93,912 / 101,748. Tracing off gave 29,988 /
33,848 and 99,322 / 109,347. The smaller guest also exceeded the
original small-window baseline. The runs do not isolate a cause.

### Local visual evidence

Under `target/arm-boots` use `apps-22396/peak.png` and the images in
`apps-70558`. Under `target/sumi/boots` use `apps-26183/peak.png` and
the images in `apps-71020`. Compare before-watch, after-watch, details,
changed, external and restored. For the action result and
both origins use action.png and system.png under apps-58144 on Arm
and apps-58875 on x86. Each repeat prints its new capture paths.

### Case ledger

Each row identifies evidence and the remaining exercise. All rows
require a repeat on combined revisions. A partial exercise carries no
release pass.

| Case | Evidence here | Still required |
| --- | --- | --- |
| G1 | Shell and launcher | Independent tiler and shell role death |
| G2 | Endpoint death and cleanup | Forgery and stale desktop IDs across restart |
| G3 | Live overlay revocation | Installed geometry-only client privacy |
| G4 | Protected review | Replacement, relogin and quiet denial matrix |
| G5 | Scoped single-file open and copy | Sibling escape and remembered access replacement |
| G6 | Login, lock and administration | Competing capture, input and clipboard clients |
| G7 | Pressure, occlusion and readmission | Concurrent writes, storms and queue exhaustion |
| G8 | Compositor and display service loss | GPU unplug, scale change and seat switch during drag |
| G9 | Lock, logout, switch and drain | Stale selections and cross-session actions |
| G10 | Rust, TCC and direct clients | Version negotiation and unsupported requests |
| G11 | Coalesced launch, external document, typed send | Background stop and dirty logout |
| G12 | Keyboard and menus | RTL, translation and accessibility review |
| L1 | Rust and C lifecycle order | Short callback table on combined build |
| L2 | Duplicate and explicit routing tests | Full instance matrix under concurrency |
| L3 | Activity, visibility and lock | Inspector focus across seat changes |
| L4 | Local command validation | Cross-client command denial and vanished targets |
| L5 | Host generation and responder checks | Hidden worker and observer destruction races |
| L6 | Dirty veto and shared model | Deferred two-window close and stale tokens |
| L7 | Clean commit and job drain | Pending saves, cancellation and hung participant |
| L8 | Opt-in placement and terminal reboot | Output replacement, expired access and crash loop |
| L9 | Typed protocol tests and live discovery | Filtered discovery, overflow and no replay |
| L10 | External open, exact save and conflict tests | Batch refusal, picker cancellation and concurrent editing |
| L11 | Fault and restart scripts | Compositor failure during deferred close |
| M1 | Inside and outside editor selection | Guest multi-selection and inactive tab |
| M2 | Shift+F10 launcher details | Complete keyboard traversal and accessibility |
| M3 | Command routing and stale choices | Live access removal during popup |
| M4 | Host menu placement tests | All edges, scales and exhausted dialog slots |
| M5 | Outside cancellation and logout | Lock, parent death and protected prompts with popup |
| M6 | Launcher inspection and shell fixture | Favourites, frame, task and dead tray owner |
