---
title: Review the proposed Asobi pilot
description: Trace a game scene through the proposed framework and plan its admission checks.
audience: developers
subsystem: frameworks
topic: asobi
status: current
order: 5
verified_at: "531017063cd468ed471591e28d43b2c7c45ee731"
sources:
  - frameworks/Cargo.toml
  - frameworks/ai/Cargo.toml
  - docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md
  - docs/invariants.md
  - Cargo.toml
  - user-std/Cargo.toml
  - user-std/sumi-gfx/Cargo.toml
  - user-std/sumi-window/Cargo.toml
  - user-std/sumi-ui/Cargo.toml
  - user-std/sumi/Cargo.toml
  - user-std/sumi/src/lib.rs
---

# Review the proposed Asobi pilot

Could a game and a level editor draw the same animated scene without making
the game depend on the editor's UI toolkit? Use that question to review
Asobi, the proposed 2D game framework.

**Design walkthrough.** This checkout has no Asobi crate. The `frameworks/` workspace is there,
with the private framework [`sumi-ai`](../../../frameworks/ai/README.md), and Asobi will join it. The revision above verifies the [design](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md)
and existing packages. Both imports below await compilation. For a public
API you can try today, see the [Kami example](README.md).

## 1. Draw the boundary

Start with two scenes, one in play and one paused in a preview. Both may
use the same sprite image. Advancing the player's animation must leave
the preview at its chosen frame. That calls for independent scene worlds
and reusable assets. Neither drawing pixels nor opening windows owns
those lifetimes. This is the case for admitting Asobi as a public,
Experimental framework in the specialized layer.

Keep the entity-component system (ECS) inside Asobi. It associates game
objects with data such as position and animation state. A caller should
be able to select an entity without naming the internal ECS library
`hecs`. Check [framework architecture](architecture.md) for the dependency
review and [conventions](conventions.md) for public types and errors.

## 2. Check what the caller would import

The proposed pilot uses the package `sumi-asobi` directly. Its prelude
would collect common names for game authors.

```rust
use sumi_asobi::prelude::*;
```

Only after Core extraction and with the corresponding feature enabled
could clients alternatively use the proposed façade, a crate that
re-exports public frameworks.

```rust
use sumi::asobi::prelude::*;
```

Keep the direct import working. The existing [`user-std/sumi` package](../../../user-std/sumi/src/lib.rs)
is an internal system client. It has no `asobi` module.

## 3. Follow a frame and a failure

1. Borrow shared resources from the application context. Let Asobi cache
   the image and give each scene its own animation state.
2. Advance only the playing scene. Render both scenes into memory with
   software rendering. Compare the preview against its previous frame.
3. Present the game through a standalone window. In a separate build,
   embed the preview through the proposed optional `AsobiView`.
4. Try loading a replacement image from user storage without an authorized
   handle. Expect a typed, recoverable error. Keep the existing preview
   available and let the user cancel. Never acquire broader access on retry.

The in-memory step needs no window. Presentation needs access to the
window system. An offline game needs neither network nor microphone nor
unrestricted file access. Linking and metadata grant nothing. Check
[service authority rule N10](../../invariants.md#11-services-phase-6) when reviewing access.

## 4. Prepare the admission review

Follow [Creating a framework](creating-frameworks.md). Record the consumers,
scope, required and optional capabilities, and each temporary dependency
with its removal condition. Obtain architectural review before admission
alongside the repository's change reviews. Check [compatibility](compatibility.md)
before promising support for any OS or SDK version.

**Pending validation.** When the crate lands, add its actual manifests,
entry point, examples and tests to this page's sources. Link its local
guides and rustdoc. Follow the [testing guide](testing.md) to compile the
direct example, check standalone and embedded builds and exercise input,
presentation and denied access in Sumi guests. Defer the second import
until the façade exists. Record results before wider conversion.
Neither SDK packaging nor finishing the flagship game *The Wanderer*
is a prerequisite for the pilot.
