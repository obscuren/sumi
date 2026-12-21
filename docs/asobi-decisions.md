# Asobi (遊び) — design conversation

20 December 2026 · Sumi · Reference checkout `23a60d4173801fbda3b945d710f690466b5e58c5`

**Status, 21 December 2026.** This is a historical record. The
[design](superpowers/specs/2026-12-20-asobi-design.md) and
[pilot plan](superpowers/plans/2026-12-20-asobi-pilot.md) now exist, and the design's
examples replace the sketches below. The text from here on is unchanged.

**Handoff for the next session.** This is a record of decisions and illustrative examples. No framework code, public API contract, specification or implementation plan has been produced. Read the forthcoming Sumi framework conventions **before** drafting either a specification or a plan. Asobi is the first example for those conventions. They were unavailable in this checkout. Reconcile packaging, names and boundaries with that document and raise conflicts with Jeff.

**Asobi means play.** Give Rust developers a small, code-first way to ship native 2D games on Sumi. Software rendering remains supported after Vulkan arrives. Bevy is a separate longer-term ambition. A small project needs neither an editor nor a special build pipeline. **The Wanderer** is the showcase, a lone traveller in a red cloak at a mountain cave overlooking waterfalls. Use its puzzles, layered scenery, inventory, dialogue and quiet stretches to judge the API.

The examples consolidate the conversation into one spelling per idea where possible. They are sketches, with imports and game-specific types often omitted. Signatures, borrowing, file schemas, versions and defaults still need validation. Later decisions supersede earlier sketches.

## Two ways to host one game

```rust
use asobi::prelude::*;

struct Player;

fn setup(ctx: &mut Context) {
    ctx.spawn((
        Player,
        Rectangle::new(16.0, 16.0, RED),
        Transform::at(160.0, 90.0),
    ));
}

fn movement(ctx: &mut Context) {
    let direction = ctx.input.axis(Key::Left, Key::Right);
    let distance = direction * 100.0 * ctx.time.delta();
    for (transform, _) in ctx.world.query_mut::<(&mut Transform, &Player)>() {
        transform.position.x = (transform.position.x + distance).clamp(8.0, 312.0);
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

The rectangle draws automatically. The eight-pixel margin keeps the centred square on screen. Without an explicit scene, the runtime supplies one. A larger standalone game uses the same runtime.

```rust
fn main() -> Result<()> {
    Asobi::new("The Wanderer")
        .resolution(640, 360)
        .window_size(1280, 720)
        .resizable(true)
        .fullscreen(false)
        .scale(Scale::Integer)
        .target_fps(60)
        .fixed_hz(60)
        .update(global_shortcuts)
        .scene::<MountainPass>()
        .run()
}
```

Kami UI can host the same scene in an optional first-party integration.

```rust
Row::new((
    AsobiView::new(MountainPass)
        .resolution(640, 360)
        .scale(Scale::Integer)
        .interactive(true)
        .grow(1),
    Column::new((
        Button::new("Play", play),
        Button::new("Pause", pause),
    )),
))
```

| Name | Role |
|---|---|
| `Asobi` | Standalone entry point. Owns dispatch and presentation through the Sumi platform, without widgets. |
| `AsobiView` | Specialized Kami view, inspired by SpriteKit's [SpriteView](https://developer.apple.com/documentation/spritekit/spriteview). Kami owns the window and dispatch. |
| `AsobiRenderer` | Draws a scene into a supplied target, analogous in purpose to [SKRenderer](https://developer.apple.com/documentation/spritekit/skrenderer). |
| `GraphicsContext` | Agreed future name of `sumi_gfx::Canvas`, also re-exported by Kami. Keep widget `Kind::Canvas` and accessibility `Role::Canvas`. No rename performed. |
| `DrawContext` | Immediate drawing API within Asobi. Distinct from the borrowed platform drawing destination. |

Keep Kami UI and Asobi siblings. Share `sumi-gfx` and `sumi-blit`. Keep game sorting in Asobi and widget painting order in Kami. No additional public rendering framework or mandatory shared command buffer. The software drawing boundary could look like this.

```rust
fn paint(&mut self, target: &mut GraphicsContext<'_>, bounds: Rect) {
    self.renderer.render(&self.scene, target, bounds);
}
```

A view supplies bounds, clipping, focus, visibility, pointer routing, scaling and opportunities to update and draw. Painting twice must not advance the simulation twice. Multiple views can host independent games. Use native Kami controls for sharp menus over pixel art, or extend Kami theming for game-styled controls. Retain editing, keyboard navigation and accessibility. An overlay might read as follows.

```rust
ZStack::new((
    AsobiView::new(Adventure).grow(1),
    PauseMenu::new(),
    NotificationBar::new(),
))
```

This composition is aspirational. Today's [Drawing](../user-std/kami/src/view.rs) is a paint callback. [Widget painting](../user-std/sumi-ui/src/paint.rs) fills the viewport. Continuous updates, raw input transitions and transparent composition need host support. Kami UI should stay independent of Asobi.

## Platform facts behind the decisions

- [Lifecycle §3](superpowers/specs/2026-12-14-sumi-phase9_1a-application-lifecycle-design.md) allows widget-free games. One main-thread dispatcher owns each event. No nested loops. Keep lifecycle, liveness and worker completions responsive even when hidden.
- [Window transport](../user-std/sumi-window/src/transport.rs) supports polling, blocking, port arming, redraw requests and exclusive frame borrows. Wait for events or a deadline, process bounded batches, advance simulation and draw when permitted. Skip unchanged frames and avoid spinning. An idle puzzle can sleep until an interaction or animation deadline.
- [Desktop invariants D7a–c and D15](invariants.md) distinguish buffer release from presentation. `Released` allows reuse of that buffer. `FrameDone` or `Discarded` retires the pending commit. The current client allows one outstanding commit and submits full damage. Continuous desktop changes currently use synthetic 60 Hz pacing. This is no guarantee of refresh rate or simulation speed.
- [Window policy](superpowers/specs/2026-12-14-sumi-phase9_4-window-policy-design.md) gives apps composited fullscreen by request. The next `Configure` determines effective state, size, scale and serial. Reject obsolete frames. Keep system shortcuts and protected prompts available. [Doom](../user-std/doom-sumi/src/lib.rs) uses a separate console borrowing path.
- [Drawing design](superpowers/specs/2026-12-15-sumi-phase9_6-drawing-typography-theme-design.md) and [current rasterizer](../user-std/sumi-gfx/src/lib.rs) support borrowed buffers, clipping, lines, masks, rectangles, alpha and nearest-neighbour images. [Text](../user-std/sumi-gfx/src/text.rs) currently supports simple runs and fixed faces. Game features below go beyond those APIs.
- The [graphics roadmap](superpowers/plans/2026-12-16-sumi-graphics.md) and the separate working draft of Iro discussed in the session point toward Mesa/Vulkan and common window-system integration. Preserve backend-neutral texture handles. GPU completion, display outcome and final release are distinct. Avoid building a speculative Vulkan ABI or exposing CPU pixel slices as every renderer's contract. The Iro draft was outside this commit.
- Aim for macOS and Linux development adapters using the same software renderer. `winit` and `softbuffer` are candidates. A memory-backed host would support simulation and rendering tests. Guest tests still matter for Sumi integration.

## Worlds, systems and state

Asobi is ECS-native. Prefer [hecs](https://docs.rs/hecs/) behind Asobi's own API, subject to Sumi validation. Components are ordinary Rust types. Use one `Context` with independently borrowable fields. Register ordinary functions individually, single-threaded in registration order. Skip system groups, automatic parallel scheduling, mandatory macros, async runtimes and injected system parameters.

```rust
Asobi::new("The Wanderer")
    .setup(setup)
    .fixed_update(movement)
    .fixed_update(collision)
    .update(dialogue)
    .draw(hud)
    .run()
```

Immediate creation returns a lightweight, copyable, world-scoped generational ID. Stale IDs cannot select a replacement entity. No separate creation builder or trailing `.id()`. Configure individual entities through the receiver.

```rust
let hero = ctx.spawn((Player, Transform::at(88.0, 124.0)));
ctx.entity(hero)
    .insert(Health(100))
    .remove::<Stunned>()
    .tag("friendly")
    .move_by(10.0, 0.0)
    .rotate(0.5)
    .scale(2.0)
    .show();

if let Some(door) = ctx.find("Village/Tavern/Fireplace") {
    ctx.entity(door).play(fade_in(0.5));
}
for enemy in ctx.tagged("enemy") {
    ctx.entity(enemy).play(fade_out(1.0));
}
```

Optional names are unique among siblings. Paths resolve from the scene root. Tags group many entities. Typed marker components suit frequent queries. Convenient `get`, `get_mut`, `hide`, `show` and `despawn` complement ordinary queries.

```rust
for (entity, health) in ctx.world.query::<&Health>().iter() {
    if health.0 == 0 {
        ctx.commands.despawn(entity);
    }
}
```

Structural changes are immediate by default. During a query, queue `spawn`, `despawn`, `insert` and `remove` through `ctx.commands`. Apply them in submission order at defined synchronization points. Exact boundaries remain open.

### Scenes and resources

Each scene owns an ECS world, systems and local resources. App systems apply across active scenes. Share assets and persistent data at application scope. A scene can carry Rust state and register systems on entry.

```rust
impl Scene for Village {
    fn preload(&self, assets: &mut Preload) {
        assets.texture("village.png");
        assets.tilemap("village.tilemap.toml");
        assets.music("village.ogg");
    }

    fn enter(&mut self, ctx: &mut Context) {
        ctx.add_system(weather);
    }

    fn update(&mut self, ctx: &mut Context) {}
    fn pause(&mut self, ctx: &mut Context) {}
    fn resume(&mut self, ctx: &mut Context) {}
    fn exit(&mut self, ctx: &mut Context) {}
}
```

```rust
ctx.scenes.push(Inventory).transparent(true).pause_below(true).block_input(true);
ctx.scenes.pop();
ctx.scenes.replace(Village).transition(Fade::new(0.5));
```

Visibility, simulation and input below an overlay are independent. Dialogue can leave waterfalls moving. Queue transitions between updates. Fade, crossfade and slide are examples. Prepare declared assets in the background. Emit `SceneLoading`, `SceneReady` and `SceneLoadFailed`. Activate on the main thread. Failure preserves the current scene. Developers choose whether to display loading UI or preload neighbours.

```rust
ctx.resources.insert(Score(0));
ctx.resources.require_mut::<Score>().0 += 100;
ctx.local.insert(Weather { wind: 0.4, rain: 0.8 });
let weather = ctx.local.get::<Weather>();
let settings = ctx.resources.get_or_default::<GameSettings>();
```

Both typed stores provide optional `get`, asserting `require`, default insertion and mutable access. Register shared data with `.resource(Score(0))`. Exiting drops local state and handlers. Shared assets can outlive any scene.

### Events and actions

```rust
ctx.on::<EnemyDied>(spawn_loot);
ctx.on::<EnemyDied>(award_experience);
ctx.emit(EnemyDied { entity: enemy, position });

ctx.entity(door).on::<Open>(open_door);
ctx.entity(door).emit(Open);
```

Use typed Rust events and callbacks. The receiver selects scope. Scene-local by default, with explicit app-wide delivery. Dispatch in registration order at safe points. Queue nested emissions without recursively entering handlers.

```rust
let disappear = parallel([fade_out(1.0), scale_to(0.5, 1.0)]);
ctx.play(coin, disappear.clone());
ctx.entity(treasure).play(sequence([wait(0.5), disappear, despawn()]));

ctx.play(door, sequence([
    rotate_to(std::f32::consts::FRAC_PI_2, 0.8),
    emit(DoorOpened { door }),
]));
```

Use composable action values. Reuse descriptions with independent execution state. Support sequencing, parallel groups, waits, repetition, easing, typed events, cancellation and replacement by channel. Despawning cancels attached actions. Define conflict rules for simultaneous writers before relying on them.

## Drawing and world coordinates

Automatic ECS drawing and immediate drawing enter one reusable ordered queue. Ascending layer, then Z-index, then stable insertion order. Defaults are zero. Automatic draws precede manual draws for equal keys. Keep persistent entity order despite ECS storage changes. Optional per-layer Y-sorting uses a ground anchor. Its exact precedence relative to Z-index needs agreement.

```rust
ctx.spawn((Sprite::new(mountains), Layer(-100), Parallax(0.3)));
ctx.spawn((Player, Sprite::new(hero), Layer(0), ZIndex(10)));
ctx.spawn((Sprite::new(branches), Layer(100)));

fn draw(ctx: &mut DrawContext) {
    ctx.layer(-50, |d| draw_clouds(d));
    ctx.layer(50, |d| draw_fog(d));
    ctx.layer(200, |d| d.text("Health: 100", vec2(8.0, 8.0), WHITE));
}
```

Support points, lines, rectangles, circles, triangles, polygons, source rectangles, flips, tints, anchors, transforms, clipping and render targets. `Image` denotes CPU pixels, `Texture` renderer-managed storage and `Sprite` a drawable description.

```rust
draw.with_camera(&camera, |world| {
    world.image(&background, Vec2::ZERO);
    world.sprite(Sprite::new(&hero)
        .source(Rect::new(32.0, 0.0, 16.0, 16.0))
        .position(position)
        .origin(vec2(8.0, 8.0))
        .rotation(angle)
        .flip_x(facing_left));
});
draw.circle(160.0, 90.0, 4.0, RED);
```

- Top left origin, X right, Y down, clockwise radians. World coordinates use `f32`, one logical pixel per default unit. Centre sprite anchors. Integer types for tiles and pixels. Prefer `glam` subject to target checks. Share geometry, vectors, interpolation, smoothing and movement helpers.
- Integer scaling centres and letterboxes with nearest sampling for pixel art. Optional pixel snapping enabled in pixel-art mode. Also support fit, stretch and native modes. Decide how to fit a window smaller than the logical target. A 320×180 RGBA surface costs 225 KiB before scaling. Final output bandwidth still matters.
- Use an implicit camera or camera entities with independent viewports for split screen, previews and minimaps. Convert input through desktop scale, viewport and `screen_to_world`. Expose `world_to_screen` and identify clicks in the bars.

```rust
let camera = ctx.spawn((
    Camera::new(),
    Follow::new(player).smoothing(0.15).deadzone(32.0, 24.0).bounds(level_bounds),
));
ctx.play(camera, parallel([
    move_to(480.0, 120.0, 3.0),
    zoom_to(1.5, 3.0),
]));
```

### Hierarchy

```rust
let sword = ctx.spawn((Parent(hero), Transform::at(12.0, 4.0), Sprite::new(blade)));
ctx.spawn((Parent(hero), Inherit::POSITION, Transform::at(0.0, -20.0), HealthBar));
ctx.reparent(sword, other_hero, Keep::World);
ctx.detach(sword, Keep::World);
```

Inherit relative position, accumulated rotation, multiplied scale and opacity, visibility, time scale and lifetime. Layer inherits unless overridden. Selective inheritance supports a health bar that stays upright. Detachment and reparenting can preserve world transforms. Guard against cycles. A default child despawns with its parent.

## Input and time

```rust
ctx.input.bind(Action::Jump, Key::Space);
ctx.input.bind(Action::Attack, MouseButton::Left);
if ctx.input.pressed(Action::Jump) { jump(); }
if ctx.input.down(Key::Left) { walk_left(); }
if ctx.input.released(Key::Shift) { stop_running(); }
ctx.input.push_context(Controls::Inventory);
ctx.input.pop_context();
ctx.on::<KeyPressed>(handle_keyboard);
ctx.on::<ActionPressed<Action>>(handle_action);
```

One input source supports polling, typed bindings, callbacks and stacked control schemes. Controllers follow platform support. Preserve short press/release pairs. Consume each edge once across catch-up ticks. Keep physical keys separate from text edits and composition. Clear held state, captures and gestures on focus loss or epoch reset. Respect modal Kami controls, focused text fields and window-manager shortcuts.

```rust
let chest = ctx.spawn((
    Name::new("Ancient Chest"),
    Sprite::new(chest_texture),
    Transform::at(180.0, 120.0),
    Interactive::new().cursor(Cursor::Hand).hit_test(HitTest::Alpha),
));
ctx.entity(chest)
    .on::<Clicked>(open_chest)
    .on::<PointerEnter>(highlight)
    .on::<PointerExit>(unhighlight);
ctx.entity(key).on::<Dropped>(try_unlock);
```

Pick in reverse visual order after coordinate conversion. Support bounds, alpha, colliders and polygons, custom cursors, hover, click, double-click, dragging, dropping and capture. Optional bubbling through parents and consumption. Keep hit testing independent of physics. Define how consumed input stops propagation before deferred gameplay events run.

```rust
ctx.time.set_scale(0.25);
ctx.time.pause();
ctx.time.resume();
let dt = ctx.time.delta_for(enemy);
let timer = ctx.after(2.0, DoorClosed { door });
ctx.every(5.0, SpawnEnemy);
ctx.play(enemy, sequence([
    time_scale_to(0.1, 0.2),
    wait(2.0),
    time_scale_to(1.0, 0.5),
]).clock(Clock::Game));
```

Real time continues while paused. Game time follows scene pause and speed. Fixed time advances in simulation ticks independent of presentation. Provide delta, elapsed, real delta and fixed delta. Offer variable, fixed and on-demand scheduling with bounded catch-up. The recovery action above uses the game clock so a frozen actor can thaw. `TimeScale` multiplies down the entity hierarchy for actions and animation. Scene timers emit typed events and return cancellable handles. Suspend needless drawing when covered, pause minimised games by default with an override, reset elapsed baseline and redraw on return.

## The Wanderer — building the opening scene

```rust
fn setup_cave(ctx: &mut Context) -> Result<()> {
    let mountains = ctx.assets.load::<Texture>("mountains.png")?;
    let water = ctx.assets.load::<Texture>("waterfall.png")?;
    let cave = ctx.assets.load::<Texture>("cave.png")?;
    let hero = ctx.assets.load::<Texture>("adventurer.png")?;

    ctx.spawn((Sprite::new(mountains), Layer(-100), Parallax(0.2)));
    ctx.spawn((
        SpriteSheet::new(water, 32, 96),
        Animation::looping(0..8, 12.0),
        Transform::at(210.0, 36.0),
        Layer(-50),
    ));
    ctx.spawn((Sprite::new(cave), Layer(0)));
    let player = ctx.spawn((
        Adventurer,
        SpriteSheet::new(hero, 24, 32),
        Animation::looping(0..4, 6.0),
        Transform::at(88.0, 124.0),
        Layer(10),
    ));
    let exit = ctx.spawn((
        CaveExit, Transform::at(240.0, 105.0),
        Hitbox::rect(48.0, 48.0), Interactive::new(),
    ));
    ctx.entity(exit).on::<Clicked>(leave_cave);
    ctx.play(player, sequence([
        wait(1.0), move_by(24.0, 0.0, 1.5), wait(0.5), emit(JourneyBegins),
    ]));
    Ok(())
}
```

### Animation, text and atmosphere

```rust
let animations = AnimationSet::new()
    .add("idle", Animation::looping(0..4, 6.0))
    .add("walk", Animation::looping(4..12, 12.0))
    .add("attack", Animation::once(12..18, 16.0)
        .on_frame(3, SwordStrike).on_finish(AttackFinished));
ctx.animate(player, "walk");
let graph = AnimationGraph::new("idle")
    .transition("idle", "walk", is_moving)
    .transition("walk", "idle", is_stationary);
```

Support direct playback, shared clips, named sets, atlases, variable frame durations, speed, reverse and ping-pong. Advance events for crossed frames even when rendering skips them. Playback state belongs to each entity. Shared animation graphs are optional. Define frame indices relative to the clip or atlas explicitly.

```rust
let font = ctx.assets.load::<Font>("adventure.ttf")?;
let dialogue = ctx.spawn((
    Text::rich("You found the [color=#FFD700]Golden Key[/color]!")
        .font(font).size(18).align(Align::Center).wrap(240.0)
        .outline(BLACK, 1).shadow(vec2(2.0, 2.0), DARK_GRAY),
    Transform::at(160.0, 40.0),
));
ctx.play(dialogue, sequence([
    reveal_text(30.0), wait(2.0), fade_out(0.5), emit(DialogueFinished),
]));
```

System, custom TTF/OTF and bitmap fonts. Literal text by default. Explicit rich markup. Reveal graphemes per second.

```rust
ctx.lighting.ambient(Color::hex(0x202838));
let torch = ctx.spawn((
    Transform::at(120.0, 80.0),
    PointLight::new().color(Color::hex(0xFFAA44)).radius(64.0).intensity(0.8),
));
ctx.play(torch, repeat_forever(sequence([
    intensity_to(0.7, 0.12), intensity_to(1.0, 0.08),
])));
ctx.spawn((
    Parent(torch),
    Emitter::new().rate(20.0).lifetime(2.0..5.0)
        .velocity(vec2(-5.0, -20.0)..vec2(5.0, -10.0))
        .size(1.0..3.0).color(WHITE).fade_out().max_particles(128),
));
ctx.emit_particles(explosion, position, 32);
```

Optional ambient, point, directional and spot lighting, emissive sprites, per-layer control and per-light shadow opt-in. Adjustable software lightmap resolution. Allocate none for unlit scenes. ECS emitters manage compact pooled particles with budgets, burst or continuous emission, shaped sources, forces, sprite animation, lifetime curves and local or world simulation. Projectiles with gameplay behaviour remain entities.

### Collision and audio

```rust
ctx.spawn((Player, Transform::at(100.0, 80.0), Collider::rect(16.0, 24.0)));
ctx.on::<CollisionStarted>(on_collision);
ctx.on::<CollisionEnded>(on_separation);
ctx.spawn((Sprite::new(box_art), Collider::rect(32.0, 32.0), RigidBody::dynamic()));
```

Native geometric intersections and ECS collision detection, masks, layers, triggers, raycasts and spatial queries. Rigid bodies, gravity, joints and contact response belong to an optional integration. Rapier is a candidate. Per-entity time and a shared physics clock need separate treatment.

```rust
let sound = ctx.assets.load::<Sound>("sword.wav")?;
ctx.audio.play(&sound);
let music = ctx.assets.load::<Music>("mountains.ogg")?;
let track = ctx.audio.play(&music).looping().volume(0.7).fade_in(2.0).start();
ctx.audio.set_volume(Bus::Dialogue, 1.0);
ctx.spawn((Transform::at(240.0, 80.0), AudioEmitter::new(waterfall).looping().radius(120.0)));
```

Audio follows Sumi's future audio infrastructure. Short resident effects, streamed music, stereo positioning, fades, crossfades, master/music/effects/dialogue and custom buses, scene cleanup and silent tests. Resolve immediate versus builder playback before finalizing signatures.

## Assets, tilemaps and prefabs

```rust
let hero = ctx.assets.load::<Texture>("hero.png")?;
let pin = ctx.assets.pin(&hero);
ctx.spawn((Sprite::new(hero.clone()), Transform::at(100.0, 80.0)));
drop(pin);
```

Cache by asset identity and type. Handles share resources. Support synchronous `load`, background `preload`, embedded bytes and typed completion events such as `AssetLoaded<Texture>`. Keep active handles and explicit pins valid. Evict unused, unpinned entries within a bounded cache. In development retain the last valid version on reload failure.

**Tilemaps are core.** Start from orthogonal maps, chunk storage, visibility culling, animated tiles, collision metadata, coordinates and layers. Use compact tile storage and ECS objects. Isometric and hexagonal maps are possible later extensions. Tiled and LDtk importers are optional.

```rust
let map = ctx.assets.load::<TileMap>("village.tilemap.toml")?;
ctx.tilemaps.register("chest", spawn_chest);
ctx.tilemaps.spawn(map)?;
```

Programmatic maps also support `TileSet::new(texture, 16, 16)`, `TileMap::new(100, 100, tileset)`, `map.set(10, 5, GRASS)` and named layers. Map object factories receive typed properties. The following TOML examples illustrate authoring choices. They do not freeze a parser.

### forest.tileset.toml

```toml
version = 1
name = "Forest"
texture = "forest.png"
tile_width = 16
tile_height = 16

[tiles.grass]
id = 1

[tiles.stone]
id = 2
solid = true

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

### village.tilemap.toml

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
"#808080" = "stone"

[[layers]]
name = "Vegetation"
tileset = "forest.tileset.toml"
z = 10
data = [
    [7, 0, 0, 7],
    [0, 0, 0, 0],
    [7, 0, 0, 0],
]

[[layers]]
name = "Foreground"
image = "branches.png"
z = 100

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

**Image** draws artwork directly. **Layout** maps each pixel colour to one tile through a palette. **Data** contains tile IDs, with zero reserved for empty space. A tileset can reference an atlas or individual images. Multiple tilesets and transparent parallax layers can coexist. PNG is primary. Additional formats depend on asset decoders. External chunks and compiled map data were discussed as options for large maps.

### torch.prefab.toml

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
let torch = ctx.assets.load::<Prefab>("torch.prefab.toml")?;
ctx.instantiate(&torch, vec2(120.0, 80.0))?;
```

Nested prefabs create independent child entities. Support per-instance overrides, built-in components and explicitly registered custom Rust components. Versioned TOML is also the preferred authoring direction for animation and particle descriptions. Open details include cycle diagnostics, missing optional modules, asset path resolution, atlas indexing, unknown properties and property type errors.

## Persistence, randomness and failure

```rust
#[derive(Serialize, Deserialize)]
struct SaveGame {
    level: String,
    position: Vec2,
    inventory: Inventory,
    score: u32,
}

fn save(ctx: &mut Context, state: &SaveGame) -> Result<()> {
    ctx.saves.write("slot_1", state)?;
    Ok(())
}
```

```rust
let save = ctx.saves.read::<SaveGame>("slot_1")?;
ctx.snapshots.capture("quicksave")?;
ctx.snapshots.restore("quicksave")?;
let critical = ctx.random.stream("loot").chance(0.15);
let variant = ctx.random.stream("world").range(0..100);
```

Developer-defined saves are primary. Include named slots, quicksaves, autosaves, migration, optional metadata and thumbnails. Use Sumi application storage with atomic replacement where supported and portable host adapters. Optional ECS snapshots opt in registered components and scene resources, remap references and version schemas. Preserve random stream states. Generate a seed by default or set `.seed(42)`. Separate gameplay and cosmetic streams. Seeds alone cannot guarantee deterministic simulation. **Recording and replay were explicitly declined**, including as a development module.

Accept infallible and fallible callbacks. Use `Result` for failure, `Option` for absence, and typed events for asynchronous errors. Missing optional artwork can use a diagnostic placeholder or configured fallback. Report bad configuration clearly. Stale handles fail safely. Shut down cleanly on unrecoverable renderer failure. Reserve panics for opted-in assertions and broken internal invariants.

## Distribution and extension

A conventional Cargo project has `Cargo.toml`, optional `Asobi.toml`, `src/main.rs`, optional scene/component/system modules and an `assets/` tree. The working package name `sumi-asobi` with library import `asobi` avoids confusion with the unrelated [existing crate](https://docs.rs/asobi/). Confirm naming with the framework conventions.

### Asobi.toml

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
```

```rust
fn main() -> Result<()> {
    Asobi::from_config("Asobi.toml")?
        .fullscreen(true)
        .scene::<MountainPass>()
        .run()
}
```

Explicit Rust options override file settings. Loose, embedded and packed assets share the same access API. Follow Sumi application bundle conventions. Ordinary Cargo development stays viable. Optional `cargo asobi new`, `run`, `pack` and `build` were discussed.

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

Compile-time Rust plugins use ordinary Cargo dependencies. Register systems, callbacks, resources, loaders, rendering extensions, prefab types and inspector integrations. Configurable plugins can take parameters. No runtime plugin ABI required.

| Core | Optional first-party features |
|---|---|
| ECS, contexts, resources, scenes, timing, input, actions and events | Kami integration, physics, future Vulkan |
| Software rendering, transforms, cameras, sprites, animation, text | Animation graphs, lighting, particles, audio |
| Mathematics, collision, assets, tilemaps, prefabs, explicit saves | Map importers and ECS snapshots |
| Runnable examples and Rust documentation | Separate development tools, excluded from `full` by default |

```toml
[dependencies]
asobi = { package = "sumi-asobi", path = "../asobi", features = ["kami", "lighting", "particles"] }
```

Feature names and package path above are illustrative. A `full` convenience feature was favoured. Keep `dev` separate. Include a Kami runtime inspector, hierarchy and registered component editing, hitboxes, cameras, lights, system profiling, resource use, event traces, pause, step and time scaling. Debug drawings include `ctx.debug.line`, `circle` and `text`.

Every public feature gets a working example. Suggested Cargo examples include `moving_sprite`, `tilemap` and `lighting`. Cover simple arcade and platform games, native menus and embedded previews alongside The Wanderer.

## Questions to carry forward

1. How do the forthcoming framework rules affect package layout, API exports, dependency boundaries and the `GraphicsContext` migration? The current checkout still exposes `Canvas`.
2. Do `hecs` and `glam` build for Sumi with suitable feature sets and allocation costs? No target validation yet. Verify query ergonomics, including mutable entity access and iteration while queuing commands.
3. Which world does an application-wide system see under a transparent overlay? Decide the exact ordering of updates, commands, deferred events, scene changes and rendering. Keep input consumption unambiguous.
4. Which Rust signatures support typed `.on::<Event>()` callbacks, fallible setup, mutable plugin registration, fluent builders, scene instances with constructor arguments and scoped action emission? The sketches express intent.
5. How should the view host expose deadlines, focus, damage and composition while retaining the existing lease rules? Measure software costs before choosing optimizations. Confirm scaling, sorting and clock edge cases described above.
6. Which serialization and image libraries fit Sumi? Clarify format validation, migration, missing-asset behaviour, resource budgets and which optional features are available on each host.

No commit, implementation or platform change was agreed as part of this discussion record.
