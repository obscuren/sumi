---
title: Creating a Sumi framework
description: Define a framework boundary, inspect dependencies and prepare a pilot for review.
audience: developers
subsystem: frameworks
topic: creating-frameworks
status: draft
order: 20
sources:
  - frameworks/Cargo.toml
  - frameworks/ai/Cargo.toml
  - docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md
  - user-std/Cargo.toml
  - user-std/sumi-gfx/Cargo.toml
  - user-std/sumi-ui/Cargo.toml
  - user-std/sumi-window/Cargo.toml
  - user-std/sumi/Cargo.toml
  - crates/sumi-graphics/Cargo.toml
---

# Creating a Sumi framework

Can a game open a window and draw a scene without installing a UI toolkit?
That question gives Asobi, Sumi's proposed 2D game framework, its first
dependency test. Find a similarly concrete test for your framework before
you create a package.

**Status.** The framework workspace exists, with one private framework,
[`sumi-ai`](../../../frameworks/ai/README.md). Its README has a filled-in admission
checklist that you can use as an example. The Asobi package and SDK distribution
described here are planned.
This guide assumes a Sumi checkout, its Rust toolchain and Python 3.

## 1. Describe the boundary

Write a short proposal that another developer can use to decide where a
feature belongs. For Asobi, the proposal could read like this.

> A game author can manage a world per scene and share assets across scenes.
> Asobi owns entity updates, animation and sprite ordering. Drawing a rectangle
> belongs to the graphics library. Opening a window belongs to the window
> client. Neither needs to understand when a game changes scenes.

Identify the first consumer, explain why an existing framework cannot reasonably
own the work and list explicit exclusions. One consumer is enough. If only one
framework needs the code and it has no independent audience, start with a
module in that framework. A private framework fits a reusable domain shared
among Sumi components. A public framework makes a commitment to application
developers.

## 2. Inspect potential dependencies

From the repository root, list the direct dependencies declared by three
existing clients. This reads manifests without building a guest.

```sh
cargo metadata --manifest-path user-std/Cargo.toml --offline --locked \
  --no-deps --format-version 1 | python3 -c 'import json, sys
for p in json.load(sys.stdin)["packages"]:
    if p["name"] in ("sumi-gfx", "sumi-ui", "sumi-window"):
        print(p["name"], sorted(d["name"] for d in p["dependencies"]))'
```

Look for `sumi-gfx` in the `sumi-ui` row. Neither the graphics client nor
the window client declares a direct dependency on `sumi-ui`. That makes
standalone rendering a reasonable starting point. The listing includes
conditional declarations and omits the resolved transitive graph. Check the
actual feature combinations in a consuming build before claiming independence.

For the pilot, record each temporary dependency, its purpose and when to
remove the exception. For example, use `sumi-gfx` for software drawing until
its provider is converted or replaced. Keep UI embedding optional. The
existing `crates/sumi-graphics` already owns low-level graphics contracts.
Resolve that naming collision during the graphics audit.

## 3. Plan the package

The workspace at [`frameworks/Cargo.toml`](../../../frameworks/Cargo.toml) shares an
edition, lints, dependencies and lockfile. Add your framework to its `members`. Each
framework versions its own package. Here is the planned excerpt for
`frameworks/asobi/Cargo.toml`. It relies on the workspace for its edition.

```toml
[package]
name = "sumi-asobi"
workspace = ".."
version = "0.1.0"
edition.workspace = true

[package.metadata.sumi.framework]
name = "Asobi"
visibility = "public"
stability = "experimental"
layer = "specialized"
```

`workspace = ".."` is needed in every framework. Without it, a program of `user-std` that also
uses a crate of `crates/` cannot load the framework: Cargo takes the root workspace for the
framework's own and does not find the shared settings. `cargo xtask test` runs the host tests of
every member.

Start with one entry crate and `src/lib.rs`. Choose descriptive names for
foundational packages. Specialized frameworks can carry names like Asobi.
Keep API names in English. Separate an internal crate under
`crates/sumi-<name>-<component>/` only when testing, isolation, compilation
cost or maintenance justifies it. Only its owner may depend on it directly.

## 4. Prepare the admission review

- Document the layer, dependencies, alternatives, temporary exceptions and
  required and optional capabilities. Say explicitly when none are required.
- Include a README with usage, changelog, getting started guide, architecture
  overview, public Rust documentation, runnable public example and automated
  tests. Keep framework-specific material with the package.
- Verify workspace discovery and resolution in a separate consuming
  `user-std` build. Compare both lockfiles for duplicate versions of crates
  supplying shared types.
- For Asobi, test scene isolation and rendering into memory on the host.
  Build with and without UI. Test input, presentation, optional embedding
  and denied access in a Sumi guest on each affected architecture.
- Record evidence and gaps for architectural review before admission.
  Review the pilot findings before converting other libraries.

Read [Framework conventions](conventions.md) for API decisions and the
[framework standard](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md)
for release obligations. Return to the [framework guide](README.md).
