# Frameworks

A framework gives developers one place to learn and use a coherent part of Sumi.
A game author should be able to draw a sprite without knowing how the window
service exchanges buffers. A developer writing a custom terminal should be able
to open a window without importing a game engine.

**Status.** The framework workspace is at
[`frameworks/Cargo.toml`](../../../frameworks/Cargo.toml). Its one member is
[`sumi-ai`](../../../frameworks/ai/README.md), a private framework with which Sumi's own
programs [ask a language model](../assistant/using-sumi-ai.md). Asobi, a game framework, is
planned as the second and the first public one. Asobi imports and framework management commands
describe future work. This checkout also supports
[building applications with Kami](../README.md). You can try the example below today.

## Follow one type through Kami

An application can receive a rectangle from one library and pass it to another
without reconstructing it. Inspect the re-exports in [Kami](../../../user-std/kami/src/lib.rs)
and the definition in [the graphics library](../../../user-std/sumi-gfx/src/lib.rs).
Kami exposes the graphics library's own `Rect` type. The two paths below refer
to the same Rust type when they resolve to the same dependency instance.

```rust
pub fn as_graphics_rect(bounds: kami::Rect) -> sumi_gfx::Rect {
    bounds
}
```

To try this in Sketch, add a `sumi-gfx` dependency next to `kami` in
`Cargo.toml`. Copy the `kami` dependency line and change both the key and
the final directory name to `sumi-gfx`. Append the function to `src/main.rs`
and run `cargo check --offline`. The compiler accepts the return value
without a conversion. [Edit's manifest](../../../apps/Edit/Cargo.toml) also
declares both dependencies.
A client using only Kami can stay with `kami::Rect`. Use a separate type when
coordinates carry different meaning, such as a world position measured in metres.

## Decide what to expose

| If you need to… | Choose… | Example |
| --- | --- | --- |
| Share an API with application authors | A public framework with a stated maturity level | Asobi's proposed game and scene API |
| Share a domain only among Sumi components | A private framework | [`sumi-ai`](../../../frameworks/ai/README.md), with no external compatibility promise |
| Split work inside one framework | A module or an owner-only crate | A renderer implementation |
| Run independently and mediate access to a resource | A service with an explicit protocol | The [window service](../../../user-std/windowd/src/main.rs) |

Visibility and maturity answer different questions. Public tells you who may rely
on the documented surface. Experimental warns that the surface can change.
A private framework has no additional privileges.

## How Asobi fits

Imagine starting a game in a standalone window. Asobi would own the scene and
sprite ordering. A window client would handle events and presentation, while
the drawing library paints into memory. An editor embedding that game could
enable the optional UI integration and host an `AsobiView`. Standalone builds
must work without UI. Both paths should keep the same scene code.

At the pilot stage an application would use the entry crate directly through
`sumi_asobi::prelude`. The later `sumi::asobi` path depends on separating today's
system client from the planned feature-gated façade. The two paths will expose
the same API. A framework must never depend on that façade.

1. [Creating a framework](creating-frameworks.md) walks through admission, layout and validation.
2. [Framework conventions](conventions.md) covers dependency direction, public types and failures.
3. [Sumi framework specification](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md) records the complete rules and migration gates.
