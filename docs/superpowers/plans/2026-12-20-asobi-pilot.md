# Asobi pilot — The Lantern

**20 December 2026 · Implementation plan for review · No milestones completed**

Build one tiny game in ordinary Rust. Run the same scene code in memory, in
a standalone Sumi window and inside a Kami application. Use the result to
evaluate the framework rules before converting any existing library.

[Asobi design](../specs/2026-12-20-asobi-design.md) §2 defines admission.
[Sumi frameworks](../specs/2026-12-20-sumi-frameworks-design.md) §6 defines
the first pilot. Apply both together. This plan chooses a test game, concrete
fixtures, working paths and proposed command names. It grants no architecture
exception, permission to commit or approval to convert another framework.

**Start here.** Confirm the assigned checkout contains both documents above.
The planning checkout is an independent clone on `codex/asobi-notes` based
on `8b88c46c`. The Asobi specification, this plan and the
[discussion record](../../asobi-decisions.md) were added on that branch after
the base, so checking out the base will not recover them. Preserve all three
and any staged work.

## What counts as complete

| Outcome | Required evidence |
|---|---|
| Framework admission | All Asobi §2 rows, including a consuming `user-std` build, both guest architectures, separate builds with and without embedding, documentation and architecture review. |
| Playable demonstration | The Lantern solves the same two-room puzzle headlessly and through both guest hosts. The game adds a small overlap test and a win screen. It does not expand the public framework gate. |
| Decision about wider adoption | Record evidence, exceptions and surprises. Review the framework rules against the findings before starting any conversion. A successful game alone cannot authorize adoption. |

**The Wanderer remains the flagship.** The Lantern is a test of the APIs
needed to make that game. The following limits apply to this pilot only.

- Draw original, embedded, low-resolution art. Bake light into the cave
  background and animate a few sprite frames. No real-time lights, particles,
  asset compiler, font pipeline, general tilemap or prefab reader.
- Use rectangular movement bounds and pickup overlaps in the game. No public
  physics system, pathfinding, inventory, general action graph or rich event
  chain. Retain the full core design, including tilemaps and prefabs.
- No audio, saves, inspector, replay, production host ports, Vulkan, loader
  changes, new service, wire protocol or speculative prerequisite frameworks.
  Keep `sumi-gfx::Canvas` until its provider migration is separately reviewed.

## Playable acceptance fixture

The following numbers are test fixtures and can change with the artwork.
Use a 320×180 logical surface, requested 1280×720 window, integer scaling
and a 60 Hz simulation. Keep all placements in one fixture shared by all hosts.
Positive Y points down. Coordinates below are logical pixels.

| Item | Proposed behaviour |
|---|---|
| Entrance | Start a centred 16×16 traveller at (24, 90). Arrow keys or WASD move at 80 pixels/s. Normalize diagonals, clamp the centre to x = 8…312 and y = 8…172. |
| Five fragments | Place 12×12 pickups at (64, 48), (64, 132), (144, 90), (224, 48) and (224, 132). Animate at least one sprite at 12 fps. Count a positive-area overlap once. |
| Door | Place a 16×40 gate centred at (296, 90). Touching it early shows a closed gate. The fifth pickup visibly opens it. Enter on overlap with the open gate. |
| Sanctuary | Enter a second, independent world. Preserve the shared 5/5 counter. Walk from (32, 90) to a lantern at (160, 90) to reveal a completion panel. |
| Controls | Draw five progress marks and a pause target in the manual overlay. Clicking the target toggles pause. Completion offers Restart by click or Enter. A restart recreates the entrance and resets progress once. |

A test can walk an axis-aligned route through the five centres in table order,
then visit the gate and lantern. Move one axis at a time and stop on overlap.
Use state predicates and bounded timeouts in guests. Never rely on one sleep
per key or exact guest frame counts. Exercise the locked gate separately.
Keep pause, win and restart input active while the movement simulation is stopped.

## Working rules and baseline

Read [invariants](../../invariants.md) D7 through D7k and D15, the
[lifecycle](../specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md),
[window policy](../specs/2026-12-14-sumi-phase9_4-window-policy-design.md),
[bundle model](../specs/2026-12-15-sumi-phase9_5-bundles-launch-permissions-design.md),
[drawing rules](../specs/2026-12-15-sumi-phase9_6-drawing-typography-theme-design.md)
and [desktop verification](2026-12-16-sumi-phase9-11-verification.md).
Keep the [graphics roadmap](2026-12-16-sumi-graphics.md) boundary between
application, compositor and display authority.

Use the repository workflow for each increment. Start with a failing focused
test or recorded baseline. One owner coordinates the shared manifests, locks,
image and runner. Independent workers may own disjoint files only. Inspect
each candidate and run independent verification. Apply the repository's review
tier to the actual change before any authorized commit. Keep architecture
review separate from change review. Stop on an unresolved contract conflict
and report the exact provider, affected check and proposed resolution.

From the assigned repository root, record these existing checks before P1.
Commands in P1–P8 that refer to new files or targets become runnable only
after the corresponding work. No check in this plan is pre-certified.

```sh
git rev-parse --show-toplevel HEAD
git status --short --branch
git worktree list
cargo metadata --locked --format-version 1 --no-deps
cargo metadata --locked --manifest-path user-std/Cargo.toml --format-version 1 --no-deps
cargo test --locked --manifest-path user-std/Cargo.toml -p sumi-gfx --lib
cargo test --locked --manifest-path user-std/Cargo.toml -p sumi-window --lib
cargo test --locked --manifest-path user-std/Cargo.toml -p kami --lib
```

Before runner or platform changes, capture the existing graphical baseline
on both architectures. Repeat after integration. Use an isolated implementation
checkout with disposable test accounts and disks. Run serially. Never use
personal Kura media, credentials, the interactive run disk or production
application installations. Keep each run's outputs and logs separate.

```sh
set -e
for arch in x86_64 aarch64; do
    cargo xtask doctor --arch "$arch"
    cargo xtask applications-check --arch "$arch" --gpu virtio
done
```

## Delivery order

P1 → P2 → P3 → P4 establishes a standalone moving sprite. P5 adds isolated
scene lifecycles and animation. P6 completes the puzzle. P7 exercises the
same game under Kami. P8 closes the evidence. Resolve the host interface
and dependency review in P1 so the embedding work cannot surprise P7.
Write docs, tests and public examples with each increment.

### P1 — Workspace, dependency graph and target probe

> **Changed on 2026-12-23:** the workspace exists. Round 1 of the [assistant](../specs/2026-12-23-assistant-design.md) (§4.6) set it up with
> its first framework, the private `sumi-ai`. Asobi is the second. So P1 does not make the workspace: it adds `asobi` to `members` in
> `frameworks/Cargo.toml` and `workspace = ".."` to the package, without which `user-std` cannot use it. The shared edition, lints and lock are
> there, and `cargo xtask test` already runs the host tests of every member.

**Own** `frameworks/Cargo.toml`, `frameworks/Cargo.lock`, `frameworks/asobi/`,
`user-std/lantern/`, the consumer workspace manifest and lock, and the build
portion of the proposed runner. Check root membership before changing it.

- [ ] Record the initial absence of `sumi-asobi` and its consumer. Join
  the dedicated workspace with its shared edition, dependencies and lints. Add an independent
  version and exactly one entry crate. Use public Experimental specialized
  metadata from Asobi §3. Discover through metadata before relying on future
  catalog tooling. Keep modules private behind `sumi_asobi::prelude`.
- [ ] Create a small `lantern` package under `user-std` with a library for
  shared scene code, a standalone binary and, in P7, a separate binary with
  a required `kami` feature. Use an explicit path dependency on `sumi-asobi`.
  Initially compile a public-API smoke test and an empty consumer. Keep game
  types out of the framework. Avoid adding a binary-only default member to
  the runner's library list.
- [ ] Probe `hecs` internally and `glam` as a math candidate. Check selected
  features, licences, target and assembly requirements, allocations, dependency
  versions and public type identity. A failed target probe blocks adoption of
  that dependency. Resolve it explicitly before building on it.
- [ ] Prototype the sealed `Query` wrapper from Asobi §3 against the real `hecs`.
  From a separate crate without a `hecs` dependency, compile `query_mut` over
  `(&mut A, &B)`, `query` over `(Entity, &A)` and a query loop that uses
  `ctx.commands` and `ctx.time`. If the wrapper leaks private types or needs
  annotations in ordinary use, settle the API before P2.
- [ ] Record transitional `sumi-gfx`, `sumi-window`, current `user-std/sumi`
  and any optional `sumi-ui` use with reason and expiry per §3. Obtain
  architecture approval before any direct transitional `kami` edge in Asobi.
  The host app can depend on Kami. No reverse dependency from Kami to Asobi.
  Confirm the generic interactive view contract covers timing, invalidation,
  focus, clipping and ordered input. Record ownership of the extension point.
- [ ] Add the build-only probe described below. Independently build both the
  framework crate and consumer through their own manifests on each target.
  Inspect actual resolved graphs and affected lockfile diffs. No accidental
  kernel workspace membership or UI dependencies in the standalone client.

Generate each new lock through its owning manifest first. After reviewing
the resolution, rerun with locked inputs. Compare shared package IDs within
each graph and source/version selections across graphs. A shared lock can
list optional crates even when the binary has no enabled edge to them.

```sh
cargo metadata --manifest-path frameworks/Cargo.toml --format-version 1 --locked
cargo metadata --manifest-path user-std/Cargo.toml --format-version 1 --locked
cargo tree --manifest-path frameworks/Cargo.toml -p sumi-asobi --locked -d
cargo tree --manifest-path user-std/Cargo.toml -p lantern --locked --no-default-features -e normal,features
cargo test --manifest-path user-std/Cargo.toml -p lantern --lib --locked
```

**Exit** — show both independent builds on x86-64 and Arm64, one entry
crate, a clean standalone graph and no private types in the public API.
Do not infer guest isolation solely from the host dependency tree.

### P2 — Runtime and world isolation

**Own** Asobi entry point, context, world, resources, scheduler and focused
contract tests in `frameworks/asobi/tests/`.

- [ ] Start with the Red Square consumer from §4 and two in-memory worlds.
  Compile a mutable builder chain, a non-`Default` scene instance, infallible
  movement and fallible setup. Test that application callbacks have no world.
- [ ] Implement implicit scene creation, scoped `Context`, one `AppContext`
  invocation per applicable step, typed stores and explicit shared state.
  Prove mutation in one local store leaves the second untouched.
- [ ] Wrap generational IDs with world identity. Test recycled and foreign
  handles, safe fluent no-ops, checked failure and `exists`. No direct
  dependency on `hecs` in client code.
- [ ] Use sequential registration order. Queue despawns during live queries.
  Verify the next system sees the removal and two pickups can retire in one
  tick. Exercise failure propagation and typed errors. Keep presentation
  independent of fixed updates and bound catch-up after a stall.

**Exit** — focused tests below pass against a synthetic clock with no window,
including identical displacement at different render cadences.

```sh
cargo test --locked --manifest-path frameworks/Cargo.toml -p sumi-asobi
cargo test --locked --manifest-path user-std/Cargo.toml -p lantern --lib
```

### P3 — Pixels before windows

**Own** private rendering modules, borrowed targets, viewport conversion,
fixture textures and memory-surface tests.

- [ ] Write pixel assertions first for a blank surface, clipped negative
  coordinates, padded stride, alpha blending, equal-key order, and a manual
  overlay between two layers. Guard pixels outside the clip must not change.
- [ ] Reuse [sumi-gfx](../../../user-std/sumi-gfx/src/lib.rs) for CPU drawing.
  Add an Asobi render queue for automatic components and manual draws.
  Sort by layer, Z-index, optional ground Y and stable ties. Paint automatic
  before manual on equal keys. Verify storage compaction cannot change order.
- [ ] Draw a moving square and a sprite from a tiny embedded pixel fixture.
  Use centred anchors, nearest integer scale and inverse mouse mapping.
  Check 320×180 at 1280×720 (4×), 800×600 (2×, bars on all sides) and
  240×135 (0.75×). Reject bar clicks. Skip empty targets without division.
- [ ] Keep renderer and simulation independent. Drawing twice must yield
  identical bytes and no state change. Add a runnable public example.

**Exit** — repeat P2 checks plus `sumi-gfx` baseline tests if modified. Save
expected pixel samples and a reference frame with its dimensions and stride.


**Scaling detail.** The current `Canvas::new` accepts desktop scales 1 and 2.
Rasterize the game to a logical surface at scale 1. Place that image in the
calculated destination rectangle under the host clip. Account for desktop
scale exactly once. Never pass 4 or 0.75 as a canvas scale. Check desktop
scales 1 and 2 with nonzero host origins and odd-sized bounds.

### P4 — Standalone window and guest harness

**Own** the Sumi adapter and the guest portion of the runner. Start with
[window transport](../../../user-std/sumi-window/src/transport.rs) and the
[direct lifecycle example](../../../user-std/borrowtest/src/bin/windowhello.rs).
Use the authorized application launch route appropriate to the guest fixture.

- [ ] Model the window state machine in focused host tests before guest work.
  Include both release/completion orders, discard, a busy frame, obsolete
  configure serials, peer loss and a close during a blocked presentation.
- [ ] One main-thread dispatcher services window, lifecycle and timed wakes.
  Keep handling input while a commit is outstanding. Use existing readiness
  and deadline facilities. If a necessary operation is hidden, review the
  narrowest provider hook. Avoid new direct protocol dependencies.
- [ ] Acquire only current matching leases. Track `Released` separately
  from `FrameDone` or `Discarded`. Respect the current single outstanding
  commit and full damage. Request a fresh draw after visible discard or
  restore. No timeout grants reuse. Never retain frame pixels after commit.
- [ ] Translate ordered keyboard and pointer input. Preserve quick transitions
  and consume edges just once across catch-up ticks. Reset held state and
  capture on focus loss or epoch reset. Minimise, resume without a large
  catch-up, exercise compositor fullscreen and close normally.
- [ ] Run the standalone probe below on both guests. Check the moving square
  responds to real input and resize, including bars, clipped edges and
  recovery. Get permission denial from a real scoped resource request.

**Exit** — show movement and focus cancellation on screen and correlate
trace events with valid submission, retirement and release. A responsive
window and a serial success string alone are insufficient.

### P5 — Animated sprites, resources and scene activation

**Own** animation, scoped asset source, scene lifecycle and tests. Extend
the consumer to exercise the API without adding a general file format.

- [ ] Load a small embedded sprite strip through a typed store. Keep handles
  valid across a scene change. Test missing and denied lookups distinctly.
  Never fall back to process paths. Share application data explicitly.
- [ ] Test 12 fps animation against 60 simulation ticks per second. Advance
  after five ticks, handle skipped draws, wrap correctly and never advance
  on repaint. Use a distinct frame colour or region for a pixel assertion.
- [ ] Register scene instances through `.scene(CaveEntrance)`. Replace at a
  step boundary after deferred work. Last competing replacement wins.
  Prepare in an isolated `SceneContext` with read-only shared resources.
  Fail candidate entry deliberately. Keep the old scene active with no
  leaked entities, audio, saves, shared mutations or global events.
- [ ] On success call outgoing `exit` once and incoming `activated` once
  with full `Context`. Assert local resources retire, old handles cannot
  cross worlds and the shared counter survives. Use a cut in the pilot.
  No background loader, general stack, action system or crossfade required.

**Exit** — P2 host checks and standalone guest probe pass with two real
worlds and animated pixels. Keep the isolated failed-entry test repeatable.

### P6 — The Lantern playable standalone

**Own** `user-std/lantern/src/lib.rs`, game modules, fixtures, application
manifest and thin standalone entry point. Framework examples remain separate
from the game. Do not copy game logic into the runner or embedded binary.

- [ ] First encode the route, premature door contact, simultaneous contacts,
  repeated overlap, paused state, win and second run as headless tests.
  Use the public simulation entry points and a controlled clock.
- [ ] Implement movement, collection, opening the gate, room replacement and
  the final lantern. Keep count in an application resource, room data local.
  Mark each collected ID once before queuing removal. Use ordinary components
  for sprites and explicit draws for the HUD. Give the open door and final
  panel different silhouettes so colour is never the only cue.
- [ ] With identical input steps, compare state and named pixel samples
  when rendering every tick, every fourth tick and only at checkpoints.
  Include a mid-game resize and focus loss while a movement key is held.
- [ ] Assemble and launch as a normal application on the disposable desktop.
  Drive the entire puzzle, pause and restart through real input. Require
  five distinct pickups, one successful room change and a clean second run.
  Capture the entrance, open gate and completion panel on both targets.

**Exit** — a person can finish the game without any test controls. A guest
test can independently demonstrate the same outcome. A game-only defect stays
visible as a demo issue even if a smaller framework example meets §2.

### P7 — Optional AsobiView

**Own** the optional Asobi adapter, the embedded consumer and approved
generic Kami hooks. Inspect [view construction](../../../user-std/kami/src/view.rs),
[dispatch](../../../user-std/kami/src/runtime.rs), [drawing and input](../../../user-std/kami/src/runtime/auxiliary.rs)
and [widget painting](../../../user-std/sumi-ui/src/paint.rs).

- [ ] Test a game-independent fake interactive view first. Prove a deadline
  wakes an idle host, repeated paint does not advance state, removal cancels
  pending wakes and a modal control consumes a click before the canvas.
- [ ] Supply generic lifecycle, timing, clipping, focus and ordered input
  hooks. Retain the view instance across declarative rebuilds. Keep paint
  separate from ticks. The host owns the only dispatcher, surface and
  presentation. No new window or nested loop inside `AsobiView`.
- [ ] Enable the consumer's optional `kami` feature, forwarding to
  `sumi-asobi/kami`. Place `AsobiView::new(CaveEntrance)` beside native
  Pause, Resume and Restart controls. Use the same game library, progress
  and rendering path. Bind controls to that instance only.
- [ ] Check native control focus, pointer conversion under resize, clipping
  against neighbouring widgets, modal interception, lost capture, suspension,
  recovery, repeated invalidation, restart, removal and close. A native click
  cannot also trigger the game. Complete the same puzzle in both guests.
- [ ] Repeat standalone in a clean, separate build. Inspect its actual
  target graph and build artifacts for UI leakage. Test affected providers.

```sh
cargo test --locked --manifest-path user-std/Cargo.toml -p kami --lib
cargo test --locked --manifest-path user-std/Cargo.toml -p sumi-ui --lib
cargo test --locked --manifest-path frameworks/Cargo.toml -p sumi-asobi --features kami
cargo test --locked --manifest-path user-std/Cargo.toml -p lantern --lib --features kami
cargo tree --locked --manifest-path user-std/Cargo.toml -p lantern --features kami -e normal,features
```

**Exit** — the game works inside Kami with one presentation owner and remains
independently buildable without Kami. Record approval and retirement condition
for every extra dependency. An unapproved provider edge leaves embedding open.

### P8 — Documentation, qualification and adoption review

- [ ] Supply README usage, changelog, public rustdoc, getting started,
  architecture overview, capability requirements and offline examples.
  Publish one runnable example for each delivered feature using public APIs
  only. Include a headless Red Square, standalone play and hosted preview.
- [ ] Run the complete matrix below on the same candidate. Rerun affected
  host checks, desktop baselines and both variants on both guests. Check the
  public examples as executables in their intended environment.
- [ ] Measure fixed-workload CPU time per update and in-memory draw, scaling
  and copying, guest presentation latency, discarded frames, idle wakeups,
  retained resources and peak memory during replacement. Record sample
  counts, warm-up, dimensions, cadence and median/p95 where meaningful.
  Compare like-for-like builds. Distinguish software scene rendering from
  VirtIO display transport. Investigate unexplained churn, busy loops and
  memory growth across repeated restarts. Derive future budgets from data.
- [ ] Report admission and game outcomes separately. Map each §2 row to
  artifacts, note any untested paths, and write down which framework rules
  worked or need amendment. Obtain architectural review before admission.
  No wider migration follows automatically.

```sh
cargo test --locked --manifest-path frameworks/Cargo.toml -p sumi-asobi
cargo test --locked --manifest-path frameworks/Cargo.toml -p sumi-asobi --doc
cargo check --locked --manifest-path frameworks/Cargo.toml -p sumi-asobi --examples
cargo doc --locked --manifest-path frameworks/Cargo.toml -p sumi-asobi --no-deps
```

## Runner contract and qualification matrix

**New commands to implement.** These commands do not exist at the planning
base. Add parsing, help, focused argument tests and failure propagation in
[xtask](../../../xtask/src/main.rs). Put fixture support alongside
[SDK acceptance](../../../xtask/src/sdk/acceptance.rs) and reuse the existing
[package checks](../../../xtask/src/sdk/package.rs). Keep the existing
`applications-check` independent.

| First use | Proposed `asobi-check` options | Required outcome |
|---|---|---|
| P1 | `--build-only --variant standalone` | Build entry and client separately. Never boot. |
| P4 | `--variant standalone --case smoke` | Drive input, resize, release and denial against the probe. Retain this regression case. |
| P6 | `--variant standalone --case game` | Launch and solve The Lantern. |
| P7 | `--variant embedded --case game` | Solve inside Kami and exercise native controls and modal routing. |

Use [the existing pinned build path](../../../xtask/src/std_toolchain.rs)
through `ensure_for` and `build_command`. Preserve the target JSON, overlay,
build-std and linker settings. Do not substitute a host build or stock Rust
target. Build the new framework and the consuming package separately with
locked dependencies. Compile variants in separate Cargo invocations and
target directories. Never let a combined desktop build unify the standalone
game's features with the embedded host's. Record the resolved target-specific
dependencies and actual compiler inputs.

Use the same architecture locks and desktop memory selection as the existing
application check. Give each run a fresh directory under the guest's output
root, including variant, boot files, monitor socket, screenshots and serial
logs. Use `image::test_image` with the graphical profile and ordinary test
bundle installation. Refuse paths outside the disposable fixture. On timeout
stop only that run's guest, release its locks and retain failure evidence.

For the denial case provide an allowed resource and a known existing fixture
outside the game's grants. Exercise the normal authorized lookup path through
a restricted guest account. Verify a typed denial, no returned bytes, and
continued play with the allowed fixture. A missing file, mock refusal or
additional app privileges cannot satisfy this check.

Drive actual keyboard and pointer events through QEMU. Correlate screenshots,
input and application traces with guest presentation. No guest-side shortcut
may set the pickup count or force a transition. Fail on missing evidence,
unexpected fallback, guest failure or timeout. Unit-test the evidence reader
by dropping each required signal from a known good transcript.

```sh
# Proposed P8 run after the runner and both clients exist.
set -e
for arch in x86_64 aarch64; do
    cargo xtask asobi-check --arch "$arch" --gpu virtio --variant standalone --build-only
    cargo xtask asobi-check --arch "$arch" --gpu virtio --variant standalone --case smoke
    cargo xtask asobi-check --arch "$arch" --gpu virtio --variant standalone --case game
    cargo xtask asobi-check --arch "$arch" --gpu virtio --variant embedded --case game
done
```

| Evidence | Host | x86-64 guest | Arm64 guest |
|---|---|---|---|
| Workspace discovery, public API, separate locks | Required | Target build | Target build |
| World isolation, commands, animation, pixels | Required | Visible behaviour | Visible behaviour |
| Denial, focus, resize, frame lifetime, restore and close | Model checks | Required | Required |
| Standalone and embedded play through restart | Same logic in memory | Both variants | Both variants |
| Native controls, modal capture, no repaint tick | Generic view test | Required | Required |
| Performance and resource lifetime | Memory surface | Separate traces | Separate traces |

Attach a record to each result with revision or candidate tree, command,
target, toolchain, enabled features, accelerator, CPUs, RAM, display path,
resolution, output location, outcome, skips and remaining risks. Record
host-only fields as inapplicable where appropriate. A skip stays open.
No screenshots, build outputs or personal data belong in the plan itself.
