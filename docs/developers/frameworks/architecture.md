---
title: Review a proposed framework dependency graph
description: Check workspace boundaries, shared types and optional dependencies using the Asobi design.
audience: developers
subsystem: frameworks
topic: architecture
status: current
order: 10
verified_at: "4acf9e84d20859b56054ff013da41f804954e4c7"
sources:
  - frameworks/Cargo.toml
  - frameworks/ai/Cargo.toml
  - docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md
  - Cargo.toml
  - user-std/Cargo.toml
  - user-std/sumi-gfx/Cargo.toml
  - user-std/sumi-window/Cargo.toml
  - user-std/sumi-ui/Cargo.toml
  - user-std/sumi/Cargo.toml
---

# Review a proposed framework dependency graph

A game can avoid every UI call and still pull in a toolkit through a
dependency. To catch this before admitting a framework, trace every path
from the game to the toolkit. This review uses the [approved design](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md).
The [Asobi pilot](asobi.md) remains proposed. The workspace that it will join exists, with one
private framework, [`sumi-ai`](../../../frameworks/ai/README.md).

## Locate the package owner

The workspace at [`frameworks/Cargo.toml`](../../../frameworks/Cargo.toml) owns its lockfile,
shared dependencies, edition and lints. Each framework owns its version.
For Asobi, look for one public entry crate at `frameworks/asobi/Cargo.toml`
with its interface in `src/lib.rs`. Start with modules. If a component
needs its own crate, keep it under the owner's `crates/` directory and
allow only the owner to depend on it directly.

Check Cargo metadata in the root, framework and consuming `user-std`
workspaces separately. Reject accidental root membership. A path dependency
still resolves under the consumer's lockfile. Compare the resolved packages
in each build. Two copies of the crate defining a shared rectangle can
give the producer and consumer incompatible Rust types even when their
fields match. Reuse the original definition for the same concept.
Keep world coordinates distinct from pixel bounds.

## Trace each dependency

Read the layers from lowest to highest. System supports foundation, then
multimedia, application and specialized. A framework may depend on peers
or lower layers. Reject cycles and upward dependencies, including routes
through optional features and private crates. For example, put the adapter
for an application context in Asobi. An application framework importing
Asobi to provide that adapter would point upward.

The following are proposed temporary dependencies on existing packages.
Review each exception and remove it or its special treatment when its
provider is converted or replaced.

| Existing provider | Reason to allow it | Check during review |
| --- | --- | --- |
| [sumi-gfx](../../../user-std/sumi-gfx/Cargo.toml) | Software drawing | Reuse graphics types across drawing and embedding. |
| [sumi-window](../../../user-std/sumi-window/Cargo.toml) | Standalone presentation | Keep the window path usable without UI. |
| [sumi-ui](../../../user-std/sumi-ui/Cargo.toml) | Optional editor integration | Enable only for embedding. |
| [sumi](../../../user-std/sumi/Cargo.toml) | Existing system calls where needed | Isolate the client and never depend on the future façade. |

For the standalone game, disable embedding and follow transitive dependencies
again. If any path still reaches the toolkit, find the first dependency
that requires it and separate the UI code there. Then enable embedding
and check that the toolkit and Asobi agree on shared types. Inspect public
bounds, errors and re-exports for leaked implementation types in both builds.

The pilot keeps static Rust executables. It needs no new service, loader
change or prerequisite framework conversion. See [testing](testing.md)
for the evidence to collect once the packages exist.
