# Asobi (遊び) — native 2D games for Sumi

**20 December 2026 · Design for architectural review · Public · Experimental · Specialized**

Asobi lets a developer write a 2D game in Rust, run it in a standalone Sumi
window and embed the same scene in a Kami application. A small game can start
with a single function. A larger game can compose independent worlds, systems
and assets without changing the execution model. Software rendering remains a
supported backend when Vulkan arrives.

The [Sumi framework rules](2026-12-20-sumi-frameworks-design.md) govern admission,
packaging and compatibility. This document defines Asobi's behaviour. It changes
no running system. API examples describe intended usage, not tested interfaces.
The examples here supersede the sketches in the
[design conversation](../../asobi-decisions.md), which remains the record of what
was decided. **§2 is the complete pilot
gate.** The remaining sections define the full design. Their rules apply to
each feature when present. Optional features exercised by the pilot must still
be removable from the standalone build.

**Reading guide** · [Pilot](#2-first-pilot-and-acceptance-boundary) ·
[Dependencies](#3-package-and-dependency-ownership) ·
[Examples](#4-author-experience) · [Runtime](#5-runtime-contract) ·
[Rendering](#6-window-input-and-rendering-contracts) ·
[Game systems](#7-game-systems) · [Assets](#8-resources-authority-and-data-formats) ·
[Projects](#9-projects-extensions-and-quality) · [Verification](#10-technical-verification)

## 1. Purpose and boundaries

Game authors, native applications hosting interactive scenes, and Sumi's own
examples need a shared model for simulation, entity lifetime, animation, input
and ordered rendering. These responsibilities would impose game timing and
world state on ordinary widgets if added to Kami UI. They also exceed the scope
of a general drawing library.

Asobi owns the game runtime and API. Kami UI owns layout, native controls,
focus traversal and accessibility. Graphics owns general drawing operations.
The window host owns event dispatch and presentation. No new rendering
framework, service, scripting runtime, editor, loader, kernel API or wire
protocol is required. Bevy remains independent. Asobi excludes built-in
recording and replay, runtime plugin loading, automatic parallel scheduling
and mandatory dependency injection.

**The Wanderer** is the flagship. A red-cloaked traveller stands at a mountain
cave above a gorge. The scene combines parallax, waterfalls, mist, a clickable
path, dialogue, inventory and puzzles. It should sleep between changes and
allow a sharp native menu over a low-resolution world. Use smaller executable
examples to isolate features. Finishing the game is independent of admission.

## 2. First pilot and acceptance boundary

The pilot tests whether a framework can stay independent of the desktop
toolkit while serving both a standalone game and a native view. It must
demonstrate the following small slice end to end.

| Area | Pilot requirement | Fuller design beyond the gate |
|---|---|---|
| Distribution | Dedicated workspace, metadata, one public entry crate, independent consumer, static Rust, reviewed dependency exceptions | SDK bundles, façade, project tooling, migration of existing libraries |
| Runtime | Implicit single scene, two independently owned scene worlds, shared app state, scoped resources, ordinary sequential systems, safe IDs and deferred mutations during iteration | General scene stack policies, background preparation, transitions, plugins, rich event and action composition |
| Drawing | In-memory software target, a moving entity, a small animated sprite, stable layer ordering with a manual overlay, logical scaling and clipping | Full transformation and font repertoire, multiple cameras, lighting, particles, GPU |
| Integration | Standalone Sumi window without UI dependencies, separate optional interactive `AsobiView` exercise, input, focus loss, resize, presentation and denial handling | Fully themed overlays, multiple embedded views, host desktop adapters, controller and audio integration |
| Data | Small embedded fixture and explicitly scoped resource access with typed failures | General asset pipeline, tilemaps, prefabs, saves and snapshots |
| Evidence | All rows below, including documentation and architectural review | Completion of The Wanderer or all core features |

**Core** describes the eventual standard API. Tilemaps, for example, remain
core even though the pilot needs no map loader. **Optional** describes an
independent dependency choice. The pilot exercises embedding with that choice
enabled and verifies its absence separately.

### Evidence required for admission

| Check | Evidence |
|---|---|
| Discovery | `cargo metadata --manifest-path frameworks/Cargo.toml --format-version 1` discovers one `sumi-asobi` entry with the declared maturity, layer and visibility. Root workspace metadata excludes it. Resolve and build the framework and a consuming `user-std` application with independent locks. Inspect affected locks and feature graphs for drift, duplicate shared types, cycles and upward edges. |
| Public boundary | A consumer uses the prelude without depending on `hecs` or private types. Build standalone without the UI crates and separately with `AsobiView`. Review each transitional edge and its removal condition. |
| Portable behaviour | `cargo test --manifest-path frameworks/Cargo.toml -p sumi-asobi` exercises world isolation, shared resources, stale IDs, update and command order, animation, expected pixels, clipping and render ordering on a memory surface without a desktop. |
| Sumi targets | Exercise the pinned toolchain, standard library overlay and runner for affected architectures (`x86_64-unknown-sumi`, `aarch64-unknown-sumi`). Include dependencies and the consuming application. Use disposable guest disks, isolated accounts and separate outputs. |
| Standalone guest | Drive real keyboard and pointer input. Verify focus cancellation, resize, visible output, frame retirement, safe buffer reuse, suspension, recovery and close. A denied resource request produces a typed error while unrelated offline gameplay continues. |
| Embedded guest | Present the same scene in `AsobiView`. Check clipping, coordinate conversion, keyboard focus, pointer routing, modal controls and visibility. Repainting alone advances no simulation. Confirm one dispatcher and one presentation owner. |
| Developer experience | README with usage, changelog, public rustdoc, getting started, architecture overview and runnable examples using only public APIs. Compile-test examples wherever practical. Make documentation usable offline. |

Record the tested revision, commands, target, toolchain, runner, guest setup,
outcomes, skips, limitations and remaining risks. Missing evidence stays open.
Record findings against the framework rules and obtain architectural review
before admitting Asobi. Review pilot findings before broad conversions.
Normal change review also applies. No framework
build, guest result, dependency approval or architectural sign-off is claimed here.

## 3. Package and dependency ownership

`frameworks/Cargo.toml` owns a dedicated workspace, lockfile, shared dependency
declarations, edition and lints. `frameworks/asobi/Cargo.toml` defines the one
entry crate with `src/lib.rs`. Prefer modules. Only Asobi may use any internal
`crates/sumi-asobi-<component>/` packages. Omit empty directories. The manifest
is authoritative for catalog data. This excerpt illustrates the initial identity.

```toml
[package]
name = "sumi-asobi"
version = "0.1.0"
edition.workspace = true

[package.metadata.sumi.framework]
name = "Asobi"
visibility = "public"
stability = "experimental"
layer = "specialized"
```

Use `sumi_asobi::prelude::*` during the pilot. Provide explicit module imports
and keep specialist types out of the prelude. A future feature of the optional
`sumi` façade may re-export `sumi::asobi`. Asobi never depends on that façade.
Keep independent semantic versions and apply the framework maturity and
deprecation rules. The example version implies no published release.

### Dependency ledger

Every transitional edge below is scoped to the adapter that needs it. Record
actual edges and expiry in the pilot evidence. At provider conversion or
replacement, remove the exception and either migrate to the supported provider
or remove the edge. Never introduce a placeholder provider.

| Provider | Purpose and limit | Exit condition |
|---|---|---|
| `user-std/sumi-gfx` | Software drawing, fonts and clipping. Reuse its existing blit path. | Adopt the reviewed Graphics API upon conversion. |
| `user-std/sumi-window` | Standalone window transport on Sumi only. Hide leases and wire events. | Adopt Window on conversion. |
| Current `user-std/sumi` | Use existing lifecycle and bundle re-exports only where needed. This is the legacy client. | Migrate when Core and the application APIs replace it, before it becomes the façade. |
| Optional `user-std/sumi-ui` | Toolkit primitives only if the embedding adapter needs them directly. | Adopt the converted UI surface or drop the edge. |
| Optional `user-std/kami` | The current declarative `View` and runtime live here. Kami provides the generic interactive view contract. A direct edge needs explicit architectural approval beyond the named pilot exceptions. | Replace with the supported UI adapter on conversion or remove when neutral hooks suffice. |

Check the resolved graph across features and workspaces, including transitive
dependencies of the legacy client. No cycles or upward edges. The application
framework and Kami must never import Asobi. If an adapter requires another
legacy crate, record its reason, scope, approval and expiry before use.

`hecs` stays internal. Asobi owns entity IDs, queries, errors, iterators and
bounds. Prefer `glam` behind compatible mathematical types if target checks
succeed. Check target support, feature cost, duplicate crate identities and
licensing before adoption. Keep private types out of public signatures,
including adapters, error causes and trait bounds.

Hiding `hecs` means Asobi needs its own sealed `Query` trait. Implement it for
`Entity`, `&T`, `&mut T` and tuples of these. Keep the mapping to `hecs` in a
private supertrait that callers cannot name. Components must be
`Send + Sync + 'static`, as `hecs` requires. P1 proves this wrapper against the
real crate, because a successful `hecs` build alone does not.

Follow canonical ownership as providers emerge. Core owns system handles,
Foundation owns shared geometry, Math owns vectors, Graphics owns colour and
`GraphicsContext`, Asobi owns `Transform2D`, `Sprite`, `Scene` and `Entity`.
Re-export shared public types with their original identity. Distinguish world
geometry from pixel bounds. `Transform` in a convenience prelude may alias
`Transform2D` without defining another type. The intended `Canvas` to
`GraphicsContext` rename can wait for the provider audit. Preserve
`Kind::Canvas` and `Role::Canvas`. Resolve the existing `sumi-graphics` name
collision in the Graphics audit, outside Asobi.

## 4. Author experience

The default game uses automatic ECS drawing. No editor, bespoke compiler,
async executor, system graph or widget dependency is necessary.

```rust
use sumi_asobi::prelude::*;

struct Player;

fn setup(ctx: &mut Context) {
    ctx.spawn((
        Player,
        Rectangle::new(16.0, 16.0, RED),
        Transform2D::at(160.0, 90.0),
    ));
}

fn movement(ctx: &mut Context) {
    let dx = ctx.input.axis(Key::Left, Key::Right) * 100.0 * ctx.time.delta();
    for (pose, _) in ctx.world.query_mut::<(&mut Transform2D, &Player)>() {
        pose.position.x = (pose.position.x + dx).clamp(8.0, 312.0);
    }
}

fn main() -> Result<()> {
    Asobi::new("The Red Square")
        .resolution(320, 180)
        .background(BLACK)
        .setup(setup)
        .update(movement)
        .run()
}
```

A standalone game and a host application can instantiate the same scene.
Pass an instance to `.scene(MountainPass)`, `AsobiView::new(MountainPass)`
or `ctx.scenes.replace(MountainPass)`. Stateful scenes can instead supply
`MountainPass::new(difficulty)`. No `Default` bound or type-only registration.

Configuration and registration take `&mut self` and return `&mut Self`.
Plugins use the same methods through `&mut Asobi`. Terminal `run()` finalizes
and transfers configuration into the internal runtime, returning `Result<()>`.

```rust
Asobi::new("The Wanderer")
    .resolution(640, 360)
    .window_size(1280, 720)
    .resizable(true)
    .fullscreen(false)
    .scale(Scale::Integer)
    .target_fps(60)
    .fixed_hz(60)
    .resource(Score(0))
    .global_update(global_shortcuts)
    .scene(MountainPass)
    .run()
```

```rust
Row::new((
    AsobiView::new(MountainPass)
        .resolution(640, 360)
        .scale(Scale::Integer)
        .interactive(true)
        .grow(1),
    Column::new((Button::new("Pause", pause), Button::new("Resume", resume))),
))
```

In mixed applications qualify conflicting UI and game names. `AsobiView`
belongs to the optional adapter. Embed a scene without starting a second
`run()`. A hosted game can combine a full-window view with native settings,
inventory or dialogue. Prefer theming Kami controls for custom skins. Games
remain free to draw their own HUD without any UI toolkit.

### The Wanderer beyond the pilot

This full-design sketch adds a moving waterfall and an interactive exit.
A menu can cover the exit while the waterfall continues. The animation
advances at 12 frames per second regardless of the window's display rate.

```rust
fn enter_cave(ctx: &mut SceneContext) -> Result<()> {
    let water = ctx.assets.load::<Texture>("waterfall.png")?;
    ctx.spawn((
        SpriteSheet::new(water, 32, 96),
        Animation::looping(0..8, 12.0),
        Transform2D::at(420.0, 72.0),
        Layer(-50),
    ));
    let exit = ctx.spawn((
        Name::new("Mountain path"),
        Transform2D::at(480.0, 210.0),
        Hitbox::rect(96.0, 96.0),
        Interactive::new().hit_test(HitTest::Collider),
    ));
    ctx.entity(exit).on::<Clicked>(leave_cave);
    Ok(())
}

fn leave_cave(ctx: &mut Context, _: &Clicked) {
    ctx.scenes.replace(MountainPass).transition(Fade::new(0.5));
}
```

## 5. Runtime contract

### Worlds, resources and lifecycle

A host application context owns shared assets, settings and persistent state.
Each scene owns a world, systems, handlers, timers, cameras and local resources.
An embedded instance has its own stack and input route. Sharing application
resources is explicit at the host boundary. `Context` borrows only the facilities
needed for a system invocation. Stateless geometry works without a context. No
mutable global current game.

**Borrowing rule.** Fields of `Context` are independently borrowable, so no
field may reach into another. An operation that needs the world is a method on
`Context`, such as `ctx.spawn` or `ctx.spawn_tilemap`, or a request applied
later, such as `ctx.commands`, `ctx.scenes` or `ctx.snapshots`. A `Context`
method borrows everything, so it cannot run inside a live query. Every such
method that a system could need there has a queued form in `ctx.commands`.

```rust
ctx.resources.insert(Score(0));
ctx.resources.require_mut::<Score>().0 += 100;
ctx.local.insert(Weather { wind: 0.4, rain: 0.8 });
let weather = ctx.local.get::<Weather>();
let settings = ctx.resources.get_or_default::<GameSettings>();
```

Both typed stores provide optional access, explicit assertion and default
insertion with mutable equivalents. `require` asserts a programmer-established
invariant. Never use it to handle unavailable authority or expected load failure.

### Scope of callbacks

Each host with no explicit scene creates an implicit one. Register `.update`
for scene-local work and `.global_update` for application-wide work. A global
shortcut fires once even when several worlds are visible.

| Receiver | Available during | Access |
|---|---|---|
| `AppContext` | Application callbacks | Input, application time, authorized assets, shared resources and scene requests. No implicit world, local store or entity commands. |
| `SceneContext` | Candidate `enter` | Candidate world, local resources and registrations, scoped asset preparation, read-only shared resources. |
| `Context` | Active scene callbacks | Application facilities plus this scene's time, world, local resources and commands. |

```rust
fn global_shortcuts(ctx: &mut AppContext) {
    if ctx.input.pressed(Key::Escape) {
        ctx.scenes.push(Settings);
    }
}

impl Scene for Village {
    fn enter(&mut self, ctx: &mut SceneContext) -> Result<()> {
        let map = ctx.assets.load::<TileMap>("village.tilemap.toml")?;
        ctx.spawn_tilemap(map)?;
        Ok(())
    }

    fn activated(&mut self, ctx: &mut Context) {
        ctx.resources.require_mut::<Progress>().visited_village = true;
    }
}
```

### Scene changes and failure recovery

```rust
ctx.scenes.push(Inventory).transparent(true).pause_below(true).block_input(true);
ctx.scenes.pop();
ctx.scenes.replace(Village).transition(CrossFade::new(1.0)).allow_input(true);
```

Visibility, simulation and input below an overlay are independent. A dialogue
may block input while waterfalls continue. Call `pause` and `resume` on changes
in effective simulation state. Resuming a covered world does not activate it
a second time.

1. Collect requests during the step. Apply them only after the step's systems
   and budgeted event processing. Among competing replacements of the same
   scene the last request wins. Diagnose superseded requests in development.
   Keep explicit pushes and pops in submission order. Invalidate obsolete
   completions when a request loses its target.
2. Allow `preload` to declare assets for background preparation. Support
   neighbouring scenes and custom loading UI. Keep the current world live.
   Create an independent candidate and run `enter` once before replacing the
   current world. Prevent candidate callbacks from changing shared state,
   writing saves, starting audio or delivering application events. Hold
   deferred effects locally until activation. This guarantee covers work
   routed through Asobi. Game code must avoid independent external side
   effects during preparation.
3. On failure discard the candidate, registrations and pending effects.
   The current scene remains operational. Emit `SceneLoading` for progress,
   `SceneReady` for successful preparation and `SceneLoadFailed` on failure.
   Never commit an invalid candidate, even under a continue-on-error policy.
4. Commit successful activation on the main thread between steps. For an
   animated replacement, first secure a frozen image of the outgoing scene.
   A 640×360 four-byte surface takes 900 KiB. Call the outgoing scene's `exit`
   once, retire its subscriptions and release its world. Install the incoming
   world, call `activated` once with full access and release its deferred
   effects. A push retains the underlying world. A pop exits the removed one.
5. The incoming scene updates and draws during fades, crossfades and slides.
   Composite the frozen image without ticking the retired world. Release it
   after the effect and its final reader finish. Block and discard gameplay
   input during the effect by default. `.allow_input(true)` opts in. Keep
   application shortcuts, window events and system controls responsive.

### Entity operations and hierarchy

```rust
let chest = ctx.spawn((
    Name::new("Ancient Chest"),
    Sprite::new(chest_texture),
    Transform2D::at(180.0, 120.0),
    Interactive::new().cursor(Cursor::Hand).hit_test(HitTest::Alpha),
));
ctx.entity(chest)
    .tag("interactable")
    .insert(Locked)
    .on::<Clicked>(inspect_chest)
    .on::<PointerEnter>(highlight)
    .on::<PointerExit>(unhighlight);
```

`spawn` immediately returns a copyable, generational, world-scoped ID.
`entity(id)` selects the fluent receiver. No separate creation builder or
`.id()`. Support reads, insertion, removal, movement, rotation, scaling,
visibility, parenting, detachment, actions and destruction. A stale or wrong-world ID makes fluent mutations no-ops,
with development diagnostics. Reads return absence. `ctx.exists(id)` checks
validity and `ctx.try_entity(id)?` obtains a checked receiver or propagates a typed error.
Neither path can affect another world or a recycled ID. Optional names are unique among siblings. `find` accepts
root-relative paths. `tagged` selects groups. Use ordinary marker types for
frequent queries.

```rust
for (id, health, pose) in ctx.world.query::<(Entity, &Health, &Transform2D)>().iter() {
    if health.0 == 0 {
        ctx.commands.emit(EnemyDied { entity: id, position: pose.position });
        ctx.commands.despawn(id);
    }
}
```

A query yields exactly the items it names. Name `Entity` to receive the ID.
`query` returns a guard that is read with `.iter()`. `query_mut` iterates directly.

Changes are immediate unless explicitly queued. During a live query use the
disjoint `commands` field. It offers `spawn`, `instantiate`, `despawn`, `insert`,
`remove`, `reparent`, `detach`, `emit`, `emit_to`, `play`, `animate`, `after` and
`every`. An optional module adds queued forms of its own methods, such as
`emit_particles`. The two timer calls return their cancellable handle at once.
The other queued calls return nothing, so use the direct form when the new ID is
needed. Flush in submission order after each system, event
handler and lifecycle hook once borrows end. Revalidate each target before
applying a command. If the target or a named parent no longer exists, skip the
command with a development diagnostic, as the fluent receiver does. This is not
a failure and never reaches the error policy.

A queued event joins the event queue at the flush, behind events already emitted
directly. All commands from that flush apply before any handler runs, so a
handler never finds the dead enemy still alive. A queued command that fails for
any other reason, or an event that finds the queue full, reports its typed
failure through the error policy in §9.

```rust
let sword = ctx.spawn((Parent(hero), Transform2D::at(12.0, 4.0), Sprite::new(blade)));
ctx.spawn((Parent(hero), Inherit::POSITION, Transform2D::at(0.0, -20.0), HealthBar));
ctx.reparent(sword, other_hero, Keep::World);
ctx.detach(sword, Keep::World);
```

Reject cycles and cross-world parents. Compose local transforms into world
transforms. Inherit position, rotation, scale, opacity, visibility, time scale
and lifetime by default. Inherit layer unless overridden. Selective inheritance
can keep a health bar upright. Ordinary children despawn with the parent.
Report impossible world-preserving changes without partially reparenting.

### Systems, events and clocks

Register individual `setup`, `fixed_update`, `update` and `draw` functions.
Execute sequentially in registration order within a stage. Conditions belong
in Rust. The same registration methods accept callbacks returning `()` or
`Result<()>`, including setup, systems and typed event handlers. Normalize
the two return shapes internally. No separate `try_setup` family. Named
functions need no annotations. A closure passed to `.on` must state its
parameter types, for example `|ctx: &mut Context, _: &Clicked|`. Scene
registrations end with their world. See §9 for failure policy.

```rust
ctx.on::<EnemyDied>(spawn_loot);
ctx.on::<EnemyDied>(award_experience);
ctx.emit(EnemyDied { entity: enemy, position });
ctx.entity(door).on::<Open>(open_door);
ctx.entity(door).emit(Open);
ctx.commands.emit_to(door, Open); // the same event from inside a query
```

Ordinary Rust types identify events. The receiver selects scope. Default to
scene-local callbacks and provide explicit application delivery. Dispatch in
registration order. Enqueue nested emissions without re-entering handlers.
Dropping a scope invalidates its pending callbacks. Events that must outlive
an entity carry value data such as the death position.

The host waits for a bounded event batch, deadline, presentation feedback or
worker completion. It services lifecycle events even when drawing is suspended.
Support variable updates, bounded fixed-step catch-up with optional interpolation
and on-demand updates. Never drive simulation by counting presented frames.
After a long suspension reset the elapsed baseline. Keep the requested render
rate independent of the simulation frequency.

| Clock | Meaning |
|---|---|
| Real | Monotonic elapsed time, independent of gameplay pause. |
| Game | Scene time after pause and speed controls. |
| Fixed | Simulation steps at the configured interval. |
| Entity delta | Applicable game step multiplied by inherited and local `TimeScale`, as resolved at the start of the step. |

```rust
let dt = ctx.time.delta_for(enemy);
let timer = ctx.after(2.0, DoorClosed { door });
ctx.every(5.0, SpawnEnemy);
ctx.play(enemy, sequence([
    time_scale_to(0.1, 0.2), wait(2.0), time_scale_to(1.0, 0.5),
]).clock(Clock::Game));
```

`delta_for` must work inside a mutable query, so it cannot read the world.
Before each step the runtime resolves every entity's effective scale into
`ctx.time`. All systems in a step therefore agree. A change to `TimeScale` or
the parent takes effect on the next step. An entity spawned during a step
gets its scale on insertion, from its parent's resolved scale and its own. A
stale ID yields zero, with a development diagnostic.

Timers return cancellable handles and default to scene lifetime. Built-in
actions and animation respect entity time. The explicit game clock above
lets an actor recover even if its own clock reaches zero.

### Execution order and event limits

1. Process lifecycle and UI input first. Decide focus, capture and consumption
   synchronously. Queue typed notifications only for the chosen routes.
2. Run application callbacks once per applicable step with `AppContext`.
   Visit eligible worlds bottom to top. Paused worlds skip gameplay. Run the
   scene update hook once per variable step before local updates.
3. **After each system**, flush its deferred commands, then dispatch queued
   events before the next system, subject to the step budget. Apply the same
   boundary after lifecycle hooks. For each event invoke handlers in
   registration order, flushing commands after each handler. Append newly
   emitted events to the FIFO. Never dispatch recursively. Recheck recipient
   generations and discard callbacks belonging to retired scopes.
4. Advance built-in motion, actions and animation once per applicable step
   on their respective clocks. Resolve collisions after movement using
   current transforms. Built-in systems follow the same flush and dispatch
   rules. Apply pending scene changes at the step boundary.
5. Refresh visible transforms and cameras. Render bottom to top when
   permitted. Skip unchanged work. Drawing cannot tick a scene.

For example, combat can queue `EnemyDied` and a despawn (§5). The despawn
takes effect before the loot handler, so the event carries position and
loot data. Enemy AI runs after dispatch and cannot process the dead enemy.

Share a configurable dispatch budget across all drains in a simulation step.
On exhaustion, preserve undelivered work in order for the next step, ahead
of new events. Do not retry in the next system of the same step. Keep
simulation and lifecycle work moving. Issue a development diagnostic and
escalate persistent exhaustion through `.on_error()`. Bound queue capacity
separately. Surface inability to enqueue as a typed failure. Never silently
drop an accepted event because of the budget.

## 6. Window, input and rendering contracts

Follow [application lifecycle §3](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md),
[window policy](2026-12-14-sumi-phase9_4-window-policy-design.md),
[graphics and presentation](2026-12-14-sumi-phase9_1-graphical-api-design.md)
and [invariants D7–D7k and D15](../../invariants.md).

### One window owner

Standalone uses the platform dispatcher and ordinary composited window route.
Embedded uses the Kami host's dispatcher and paint cycle. No nested loop, raw
display access or console screen borrow. Keep the host responsive to close,
termination, visibility and loss even with no free buffer. Stop submission on
loss, invalidate pending work and report failure through the lifecycle.

- On `Configure`, adopt the effective dimensions, scale, state and serial.
  Rebuild or resize dependent targets and reject stale submissions. A
  fullscreen request acknowledges acceptance only. System shortcuts and
  protected prompts retain control.
- Borrow only a free, matching frame. The current [transport](../../../user-std/sumi-window/src/transport.rs)
  allows one outstanding commit, with full damage. Release grants reuse of
  that buffer. Matching `FrameDone` or `Discarded` retires the pending commit.
  Neither alone grants reuse. A discarded visible scene needs a fresh draw.
  Preserve these distinctions through accelerated presentation.
- Cancel gestures and reset held state on focus loss or input epoch reset.
  Release relative pointer state. Suspend unnecessary drawing when covered.
  Pause minimised gameplay by default with an explicit background policy.
  Redraw on return. The compositor's synthetic 60 Hz pacing is no refresh
  guarantee. Avoid polling loops and stacked sleeps.
- Kami provides a reusable interactive view contract for timed updates,
  drawing into a clipped target, input, focus, layout and visibility.
  Asobi implements it through `AsobiView` in the optional `kami` feature.
  The host schedules deadlines and invalidation. Each view has an independent
  input route. A repaint, resize or repeated preview draw never advances
  gameplay. Today's [Drawing callback](../../../user-std/kami/src/view.rs)
  supplies painting only. The [existing painter](../../../user-std/sumi-ui/src/paint.rs)
  fills its viewport. Transparent overlays must preserve game pixels.
  A transitional direct dependency still needs the review in §3.

### Input and picking

```rust
ctx.input.bind(Action::Jump, Key::Space);
ctx.input.bind(Action::Attack, MouseButton::Left);
if ctx.input.pressed(Action::Jump) { jump(); }
ctx.input.push_context(Controls::Inventory);
ctx.input.pop_context();
ctx.on::<ActionPressed<Action>>(handle_action);
```

Polling, typed action maps and callbacks share one source. Preserve presses
and releases between updates, consume edges once during catch-up and expose
held state separately. Keep text composition distinct from physical keys.
Support absolute position, relative motion and future controllers through
available platform facilities.

Modal controls and focused text responders take priority. Route a pointer
through the view bounds, desktop scale, game viewport and inverse camera.
Identify letterbox bars as outside the playable area. Pick from front to back
in actual draw order. Offer bounds, alpha, collider or polygon hit tests,
optional parent bubbling, consumption, hover, click, double-click, cursors,
drag and drop. Preserve capture through a gesture, including signed coordinates
outside the view, until release or cancellation. A UI click cannot activate
an underlying game object. Hit testing requires no physics simulation.

### Space, cameras and drawing

- Origin top left, positive X right and Y down. Clockwise radians. `f32`
  world units with one logical pixel as default. Integer pixel and tile
  coordinates. Centre sprites by default. Share vectors, rects, circles,
  lines, polygons, rays, intersections, interpolation and movement helpers.
- Provide an implicit camera or camera entities with follow smoothing, dead
  zones, world bounds, zoom, shake, independent viewports and inverse
  `screen_to_world` and `world_to_screen` mappings.
- Integer mode uses the largest fitting whole scale, centred with bars.
  Pixel-art mode enables nearest sampling and optional pixel snapping by
  default. Also provide fit, stretch and native modes. Below 1×, use a fractional
  fit preserving aspect ratio and the same inverse input mapping. A 640×360
  game fits a 480×270 view at 0.75×. Standalone developers may request
  `.min_window_size(640, 360)`. Embedded views respect their host bounds.
- `Image` is CPU data. `Texture` is a renderer-managed handle. `Sprite`
  describes a drawable region, anchor, transform, flips and tint. Support
  offscreen targets, clipping, blending, masks, lines, shapes, polygons,
  images and text. Keep raw pixel access explicit and scoped to CPU storage.

```rust
ctx.spawn((Sprite::new(mountains), Layer(-100), Parallax(0.3)));
ctx.spawn((Sprite::new(hero), Layer(0), ZIndex(10)));
ctx.spawn((Sprite::new(branches), Layer(100)));

fn draw(ctx: &mut DrawContext) {
    ctx.layer(-50, |d| draw_clouds(d));
    ctx.layer(50, |d| draw_fog(d));
    ctx.layer(200, |d| d.text("Health: 100", vec2(8.0, 8.0), WHITE));
}
```

Renderable components draw automatically. Manual draws, including scoped
`with_camera` operations, enter the same reusable Asobi queue. Sort by ascending
layer, then Z-index (both default zero), then ground-anchor Y on Y-sorted
layers only, then stable insertion order. For otherwise equal keys, automatic
draws precede manual draws. Keep entity order stable across storage changes.
A higher Z-index always overrides Y within the layer. Picking reverses the
final order.

`AsobiRenderer` borrows a destination for one draw. On software use checked
extent, stride, scale, premultiplied components, physical damage and clips
that can only narrow. Follow [drawing and typography](2026-12-15-sumi-phase9_6-drawing-typography-theme-design.md).
A 320×180 four-byte surface uses 225 KiB before scaling. Measure final
presentation copies as well as scene drawing. Native UI can retain desktop
resolution independently.

Future Vulkan rendering follows the [graphics roadmap](../plans/2026-12-16-sumi-graphics.md)
and the approved platform path when available. Share window-system integration
with other clients. Keep Mesa and Iro details outside gameplay. Separate GPU
completion, presentation and final reader release. Preserve the CPU path,
avoid obligatory readback and introduce no speculative driver interface.

## 7. Game systems

### Actions, animation and typography

```rust
let disappear = parallel([fade_out(1.0), scale_to(0.5, 1.0)]);
ctx.entity(treasure).play(sequence([wait(0.5), disappear, despawn()]));
let attack = Animation::once(12..18, 16.0)
    .on_frame(3, SwordStrike)
    .on_finish(AttackFinished);
ctx.animate(player, "walk");
```

Compose reusable action values with independent playback state. Support
sequence, parallel, repeat, easing, waits, movement, rotation, scaling,
appearance, cameras, animation, typed events and despawn. Cancel on owner
destruction. A new absolute action on the same property replaces the old
action from the current value. Redirecting a walking character never snaps
it to the old destination. Additive effects such as shake compose independently.
Named channels allow explicit cancellation and replacement.

```rust
ctx.play(player, move_to(300.0, 80.0, 1.0));
ctx.play(player, shake(4.0, 0.3));
// For an action registered on the named movement channel
ctx.entity(player).stop_action("movement");
```

Support sprite sheets, atlases, named sets, direct playback, frame durations,
speed, looping, reverse and ping-pong. Advance all crossed markers even when
rendering skips frames. Fire on entering the zero-based frame within the clip.
Offset 3 in `12..18` selects atlas frame 15. Offset 2 in `[4, 8, 12, 8, 4]`
selects frame 12. Optional shared graphs keep playback state per entity.

```rust
let label = ctx.spawn((
    Text::rich("You found the [color=#FFD700]Golden Key[/color]!")
        .font(font).size(18).align(Align::Center).wrap(240.0)
        .outline(BLACK, 1).shadow(vec2(2.0, 2.0), DARK_GRAY),
    Transform2D::at(160.0, 40.0),
));
ctx.play(label, sequence([reveal_text(30.0), wait(2.0), emit(DialogueFinished)]));
```

Support system, custom TTF/OTF and bitmap fonts. Keep text literal unless
explicitly marked rich. Reveal by grapheme, preserve UTF-8 boundaries, bound
glyph caches and match layout and paint scale. The existing text engine's
simple runs do not imply full shaping support.

### Collision, effects and audio

| Facility | Contract |
|---|---|
| Core collision | Direct geometric queries and automatic ECS collision detection. Shapes, layers, masks, triggers, raycasts, spatial queries and typed start/end notifications. |
| Optional physics | Integrate a suitable library for rigid bodies, gravity, friction, restitution and joints. Rapier is a candidate. Resolve the shared simulation clock before applying actor time scaling to contacts. |
| Optional particles | ECS emitters own bounded pools of compact particles. Burst and continuous emission, shaped sources, acceleration, drag, lifetime curves, animated sprites, seeded variation and local or world space. Gameplay projectiles remain entities. |
| Optional lighting | Ambient, directional, point and spot lights, emissive sprites, per-layer control and per-light shadow opt-in. Adjustable software lightmap resolution. Allocate no lightmap in unlit scenes. |
| Optional audio | Follow Sumi audio availability. Short resident effects, streamed music, stereo position, fades, crossfades, master/music/effects/dialogue and custom buses, scene cleanup and silent headless tests. Reuse platform mixing and decoding where available. |

```rust
ctx.on::<CollisionStarted>(on_collision);
ctx.emit_particles(explosion, position, 32);
ctx.lighting.ambient(Color::hex(0x202838));
let torch = ctx.spawn((
    PointLight::new().color(Color::hex(0xFFAA44)).radius(64.0).intensity(0.8),
    Transform2D::at(120.0, 80.0),
));
ctx.play(torch, repeat_forever(sequence([
    intensity_to(0.7, 0.12), intensity_to(1.0, 0.08),
])));
ctx.audio.set_volume(Bus::Dialogue, 1.0);
```

## 8. Resources, authority and data formats

### Authority and handles

Linking a framework, registering a plugin and declaring metadata grant no
authority. Scope every lookup to an explicit owner and authorized source.
The short form below uses an asset store already bound to this application's
bundle. Configuration names are relative to that scope. Never use process
working-directory fallback or hard-coded absolute paths. Separate application,
localized framework, embedded, shared system and authorized user namespaces.
Respect the [bundle and launch model](2026-12-15-sumi-phase9_5-bundles-launch-permissions-design.md)
on every path, including nested references, packed data and reloads.

| Operation | Required access and behaviour on absence |
|---|---|
| Headless simulation and caller-provided memory | No additional service authority. |
| Standalone presentation and input | Existing authorized application window session. Return a typed unavailable or denied error on failure. No private display endpoint. |
| Embedding | Only the host's scoped input and borrowed destination. |
| Bundled assets | Readable owner-scoped resource source. Embedded essentials need no extra file access. |
| Saves and imports | Explicit authorized storage with the requested rights. Denial leaves the running world intact. |
| Audio and development facilities | Use available, authorized facilities only when enabled. Surface typed errors on request. |

An offline game needs no network, microphone or unrestricted filesystem.
A cache hit cannot widen authority or alias different owners' resources.
Share large data only within compatible grants. Validate references, dimensions,
decoded sizes and nesting before allocating. Report failures with asset
identity and field context without disclosing unrelated paths.

```rust
let hero = ctx.assets.load::<Texture>("sprites/hero.png")?;
let logo = ctx.assets.embedded().load::<Texture>("logo.png")?;
let font = ctx.assets.system().load::<Font>("mono.ttf")?;
let fallback = ctx.assets.framework().load::<Texture>("placeholder.png")?;
let pin = ctx.assets.pin(&hero);
ctx.spawn((Sprite::new(hero.clone()), Transform2D::at(88.0, 124.0)));
drop(pin);
```

### Namespaces, references and cache policy

Use typed resource scopes. Bare API paths use the application scope by
default. Select embedded, system or framework stores explicitly. Inside
TOML each declaring file retains its own authorized namespace, including
when loaded through a nested prefab. Resolve each reference in that scope
before lookup and cache access. No implicit cross-scope fallback.

| Reference in `prefabs/torch.prefab.toml` | Resolved resource in the same scope |
|---|---|
| `textures/torch.png` | `textures/torch.png` from the root |
| `./flame.png` | `prefabs/flame.png` beside the declaring file |
| `../textures/torch.png` | `textures/torch.png` after ascending one directory |

Reject absolute paths and any traversal above the authorized root. Apply
the same rules to loose, packed and embedded assets. Validate the resolved
resource with the authorized provider.

Support synchronous loading, background preload with typed completion events,
embedded bytes and streaming. Cache by scoped identity, type and relevant
decode options. Share storage through reference-counted handles. Default
`cache_budget` to `"auto"`. A developer can specify a limit such as `"64MiB"`.
Use pilot measurements to calibrate the automatic policy.

The budget governs reusable retained assets. Sumi's application quota is
the hard limit. Evict eligible entries least recently used first and trim
further on supported memory-pressure notifications. Protect active handles,
pins and in-flight readers until their final release. Dropping a pin only
removes that retention reason. Return typed allocation failures if resources
remain insufficient.

### Core maps and prefabs

Each TOML asset family (tileset, tilemap, prefab, animation and particles)
has an independent schema version. Document supported older versions per
loader. Reject unsupported versions with the asset, requested version,
supported range and available migration guidance. Migration tools may
upgrade source files explicitly. Never silently rewrite them. Regenerate
compiled caches independently from authoring formats.

Strictly validate framework-defined fields. Reject unknown keys such as
`opactiy` with file, location, offending field and a likely correction
where available. Keep designated `properties` tables open for game data.
Registered custom components can provide their own validation. PNG is the
primary external image format. Additional decoders use the asset system.

**forest.tileset.toml** associates reusable tile IDs with an atlas or
individual images. Zero denotes empty space.

```toml
version = 1
name = "Forest"
texture = "forest.png"
tile_width = 16
tile_height = 16

[tiles.grass]
id = 1

[tiles.water]
id = 3

[tiles.water.animation]
frames = [3, 4, 5, 6]
fps = 6

[tiles.water.properties]
swimmable = true
movement_cost = 2.0

[tiles.tree]
id = 7
image = "tree.png"

[tiles.tree.collision]
shape = "rectangle"
x = 4
y = 10
width = 8
height = 6
```

**village.tilemap.toml** combines painted artwork, an image that encodes
one tile per pixel by palette, and a numeric tile grid. The two uses of PNG
have deliberately different semantics. Inline numbers identify tiles.

```toml
version = 1
name = "Mountain Village"
width = 4
height = 3
orientation = "orthogonal"

[[layers]]
name = "Mountains"
image = "mountains.png"
parallax = 0.3
z = -100

[[layers]]
name = "Ground"
tileset = "forest.tileset.toml"
layout = "terrain.png"
z = 0

[layers.palette]
"#00FF00" = "grass"
"#0000FF" = "water"

[[layers]]
name = "Vegetation"
tileset = "forest.tileset.toml"
z = 10
data = [
    [7, 0, 0, 7],
    [0, 0, 0, 0],
    [7, 0, 0, 0],
]

[[objects]]
name = "Old Chest"
kind = "chest"
x = 32
y = 16

[objects.properties]
locked = true
loot = "ancient_sword"

[[objects]]
prefab = "torch.prefab.toml"
x = 48
y = 16

[objects.light]
color = "#4488FF"
```

**torch.prefab.toml** illustrates an instance whose optional features are
enabled. The map overrides only this torch's colour.

```toml
version = 1
name = "Torch"

[sprite]
image = "torch.png"

[animation]
frames = [0, 1, 2, 3]
fps = 8
loop = true

[particles]
source = "embers.particles.toml"

[light]
color = "#FFAA44"
radius = 64
intensity = 0.8
```

```rust
ctx.tilemaps.register("chest", spawn_chest);
let map = ctx.assets.load::<TileMap>("village.tilemap.toml")?;
ctx.spawn_tilemap(map)?;
let torch = ctx.assets.load::<Prefab>("torch.prefab.toml")?;
ctx.instantiate(&torch, vec2(120.0, 80.0))?;
```

Support orthogonal maps, multiple tilesets, programmatic creation and editing,
transparent layers, compact chunks, camera culling, world/tile conversion,
animation, collision and typed properties. Ordinary cells occupy compact
storage. Registered object factories and nested prefabs produce ECS entities.
Custom components require registration. Validate dimensions, IDs, colours,
property types, cycles and unavailable features before activating a scene.
External chunk sources and compiled representations may optimize large maps
while keeping TOML usable directly. Tiled and LDtk importers are optional.
Isometric and hexagonal orientations remain possible extensions.

### Persistence and randomness

Explicit developer-defined save data is primary. Offer named slots,
autosaves, quicksaves, migrations and optional metadata and thumbnails.
Use application storage through supported APIs, never raw Kura internals.
Prefer atomic replacement where supported. Report unsupported guarantees
and failure rather than claiming success. Validate before replacing live state.

```rust
ctx.saves.write("slot_1", &state)?;
let saved = ctx.saves.read::<SaveGame>("slot_1")?;
ctx.snapshots.capture("quicksave");
ctx.snapshots.restore("quicksave");
let critical = ctx.random.stream("loot").chance(0.15);
let variant = ctx.random.stream("world").range(0..100);
```

Snapshot calls are requests applied at the step boundary, like scene changes.
Report completion and failure as typed events. A failed restore keeps the
current world. Optional ECS snapshots version registered state and remap entity
references into a new world. Never persist raw platform handles. Restore random stream
states. Generate a seed by default or accept `.seed(42)`. Independent named
streams isolate cosmetic randomness from loot and world generation. Stable
random choices alone do not ensure deterministic simulation.

## 9. Projects, extensions and quality

Ordinary Cargo projects contain `Cargo.toml`, `src/` and scoped `assets/`.
A game may add `Asobi.toml`. Explicit Rust options override file values.
Treat `Asobi.toml` as application configuration, separate from framework
metadata, installation and the application's authority.

```toml
[game]
title = "The Wanderer"

[window]
width = 1280
height = 720
resizable = true
fullscreen = false

[rendering]
resolution = [640, 360]
scale = "integer"
background = "#000000"
target_fps = 60

[simulation]
fixed_hz = 60

[assets]
root = "assets"
mode = "packed"
cache_budget = "auto"
```

```rust
Asobi::from_config("Asobi.toml")?
    .fullscreen(true)
    .scene(MountainPass)
    .run()
```

Loose files, embedded assets and packed distribution share the same logical
lookup API. Optional `cargo asobi` project commands never replace ordinary
Cargo development on compatible hosts or Sumi's framework catalog tooling.
Sumi is the production target. macOS and Linux are development and testing
goals. Evaluate `winit` and `softbuffer` there only if useful. Headless
testing needs neither. Retain static Rust executables under the
[shared library design](2026-12-10-sumi-phase7_7-shared-libraries-design.md).

### Modules and plugins

| Standard core at full scope | Optional first-party modules |
|---|---|
| ECS, contexts, resources, scenes, timing, input, actions and events | Kami embedding, physics, future Vulkan |
| Software rendering, transforms, cameras, sprites, animation, text | Animation graphs, lighting, particles, audio |
| Geometry, collision, assets, tilemaps, prefabs, saves, randomness | External map importers and ECS snapshots |
| Rust documentation and examples | Development inspector, debug drawing and hot reload |

Use optional Cargo dependencies for optional features. Keep the separate
`dev` feature outside any `full` convenience feature. Use ordinary statically
linked Rust plugins. Allow configuration and registration of resources,
systems, handlers, loaders, rendering extensions, prefab types and inspector
integrations. Plugins inherit only existing scoped authority.

```rust
struct WeatherPlugin;

impl Plugin for WeatherPlugin {
    fn build(&self, app: &mut Asobi) {
        app.resource(Weather::default())
            .update(wind)
            .update(rain)
            .on::<Lightning>(thunder);
    }
}
```

### Errors and development support

Expose `Error` and `Result<T>`. Implement `Debug`, `Display` and the applicable
standard error trait, preserve causes through opaque boundaries and support
`?` conversions. Use `#[non_exhaustive]` for extensible public enums. No
untyped public error strings. Return `Option` for absence, `Result` for
fallible calls and typed asynchronous failures such as `AssetError` and
`SceneError`. Expected failures never panic.

For a returned callback error, default to graceful termination and return
the error to the host (`Asobi::run()` for standalone games). A host may
install an explicit policy for recoverable failures.

```rust
Asobi::new("The Wanderer")
    .on_error(|_ctx, error| {
        eprintln!("{error}");
        ErrorAction::Continue
    })
    .scene(MountainPass)
    .run()
```

`Continue` resumes scheduling. `DisableSystem` removes the offending system
from future execution. `Exit` terminates cleanly. Continuing never undoes
already applied changes or activates a failed candidate. Preparation errors are handled
as `SceneLoadFailed` under §5. They never reach the default exit policy
merely because `enter` returned an error. Unrecoverable runtime errors always
terminate the affected runtime. An embedded failure returns control to its
host.

Diagnose bad configuration before launch. Optional missing artwork can use
an explicit fallback. Keep the last valid resource on reload failure.
Terminate cleanly on unrecoverable renderer loss. Limit development inspection
to the authorized game. Include hierarchy, registered component edits,
collision, camera and light overlays, per-system timings, memory, assets,
event traces, pause, single-step, scaling and immediate debug drawing.

Provide a working public example for each delivered feature. Cover the red
square, animation, layers, cameras, picking, action events, tilemaps, lighting,
gameplay, native menus and a live embedded preview. Use simple arcade and
platformer examples alongside The Wanderer. Exercise portable logic and pixels
on hosts and OS interactions in disposable guests. When a module ships, cover
its failure and cancellation paths as well as successful use.

## 10. Technical verification

§2 defines admission. The checks here apply as the corresponding features
ship. Only the pilot subset gates admission. Record commands, targets,
outcomes, skips and remaining risks. These are checks to run, not test results.

| Pilot area | Evidence to collect |
|---|---|
| Consumer | Compile a separate client using the mutable builder, an instance without `Default`, both callback return types and disjoint queries and commands. Compile a query loop that uses `ctx.commands` and `ctx.time`. Inspect the public surface for leaked private types. |
| Dependencies | Verify `hecs`, the proposed `glam` integration and shared type identity on both Sumi targets. Inspect standalone and embedded graphs and document any reviewed transitional edge. |
| Worlds | Show that a despawn during iteration is visible to the next system. Reuse an ID slot and pass a foreign ID. Verify isolation, shared resources and checked access. |
| Display | Check layer ordering, clip bounds, fractional fit and pointer round trips. Advance animation across skipped draws. Exercise the generic interactive host and compare repeated renders without simulation advancement. |
| Resource access | Load an embedded fixture. Deny a scoped request and confirm a typed failure while unrelated play continues. |
| Measurement | Separate in-memory drawing cost from guest composition and presentation. Record memory use and pressure before selecting automatic cache limits. |

| Full-design area | Verification as delivered |
|---|---|
| Callbacks and events | Verify typed callback inference and plugin registration. Inside a live query, queue an event beside a despawn, an action and a timer, and confirm handlers run after the removal. Trace command flushes between handlers, nested emissions, carry-over, bounded capacity, diagnostics, default exit and recovery policies. |
| Entity time | Read `delta_for` inside a mutable query. Check that it is fixed within a step, follows a frozen parent, covers entities spawned mid-step and is zero for a stale ID. |
| Scenes | Exercise a global shortcut once under overlays. Compete replacements and ordered pushes and pops. Fail entry without leaking effects. Trace exit, activation, frozen-image release and gameplay input suppression or opt-in. |
| Visual behaviour | Check Z before ground Y, stable ties, reversed pick order, minimum size, clip-relative animation markers, redirection from current position and additive shake. |
| Assets | Test root and file-relative paths in nested references, namespace escape rejection, independent versions, explicit migration, strict fields and custom properties. Exercise automatic and fixed cache budgets, LRU pressure, pins, live handles and allocation denial. |
| Provider integration | Verify audio and GPU behaviour against the respective platform contracts when available. Repeat software rendering checks independently. |
