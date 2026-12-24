# Sumi frameworks

**20 December 2026 · Architecture and adoption rules · First pilot: Asobi**

> **State on 23 December 2026:** the workspace `frameworks/` exists. Its first framework is the private `sumi-ai`, built with round 1
> of the [assistant design](2026-12-23-assistant-design.md) §4.6. Asobi is the second, and still the pilot for these rules (§6).

Start with one new framework. Use Asobi to test the rules below before converting existing
libraries. The commands, package examples and SDK layouts describe planned work.
This specification changes no running system, application protocol or permission. Preserve the
[system invariants](../../invariants.md), [application lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)
and [shared library design](2026-12-10-sumi-phase7_7-shared-libraries-design.md).

## 1. Decide what deserves a framework

A framework owns a coherent development domain. A public framework supports application
developers and Sumi components under its declared stability policy. A private framework serves
Sumi internally without an external compatibility promise. An implementation crate belongs
to one owner and offers no contract outside it. A service runs independently. Creating a
framework never requires creating a service.

Use this checklist for **every new framework**, including conversions.

- [ ] Explain why this deserves a framework, why an existing framework cannot reasonably own
  it and what is explicitly outside its scope. Check for duplicate functionality and types.
- [ ] Identify its consumers, layer, dependencies, visibility, stability and required versus
  optional capabilities. Multiple existing consumers and a stable API are unnecessary.
- [ ] Provide the layout, public interface, documentation, examples and tests below.
- [ ] Review the dependency graph, target compatibility and authority boundaries. Record
  any transitional exception and its removal condition.
- [ ] Obtain architectural review before admission. New public frameworks default to Experimental.

This specification owns common rules. Each framework documents local decisions and boundaries.
Generate the catalog from Cargo metadata, including versions, maturity and dependency edges.
Keep one source for each fact. Require explicit architectural review for creation, private to
public promotion, promotion to Stable, new mandatory framework dependencies, layer changes,
breaking public changes, deprecation, mergers and exceptions. Ordinary work follows the
existing repository workflow. Architectural review supplements the required change reviews.

## 2. Source layout and identity

Create a dedicated Cargo workspace at `frameworks/Cargo.toml` with its own lockfile,
shared dependency declarations, edition and lint policies. Version each framework independently.
Keep visibility in metadata. Use descriptive foundational names and allow named specialized
frameworks. Keep API vocabulary English. The following is an illustrative manifest excerpt
for `frameworks/asobi/Cargo.toml`.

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

Each `frameworks/<name>/` starts with exactly one entry crate, `sumi-<name>`, at the
directory root with `src/lib.rs`. Prefer modules until isolation, compilation cost, testing
or maintainability warrants `crates/sumi-<name>-<component>/`. Only the owner may depend
directly on those crates. Keep their organization invisible to callers. Add `resources/`,
`tests/`, `docs/` and `examples/` as needed, omitting empty directories.

## 3. Dependencies and imports

Order layers from system through foundation, multimedia, application and specialized.
Dependencies may point down or sideways. Reject cycles and upward edges, including through
internal crates and optional features. Make optional functionality use optional dependencies.
Public frameworks may use private frameworks internally. Keep private types out of the public
API, including bounds, errors and re-exports. Keep implementation protocols behind the API.

Expose a curated `prelude` in every public framework. Keep explicit imports available and
specialized APIs in discoverable modules. Re-export frequently used public types with their
original identity. No platform-wide glob prelude.

- During the pilot, clients use `use sumi_asobi::prelude::*;`.
- After Core extraction, clients may also use `use sumi::asobi::prelude::*;` with the
  corresponding feature enabled. The optional `sumi` façade only re-exports public frameworks
  behind features. Register each public framework there once available. Never depend on
  the façade from a framework. Direct imports continue to work.

Give each shared concept one canonical definition. Reuse it across frameworks and ensure
consumers resolve compatible versions to the same crate instance. Distinguish genuinely
different semantics such as pixel bounds and world coordinates. Proposed ownership follows.

| Domain | Examples |
| --- | --- |
| Core | System handles, capabilities and system errors |
| Foundation | Point, Rect, Size, Insets |
| Math | Vec2, Mat4, Quaternion |
| Graphics | Color, Gradient, Path, GraphicsContext |
| Asobi | Sprite, Transform2D, Scene, Entity |

These examples do not require new prerequisite frameworks or immediate renames.

## 4. Runtime contracts

**Errors.** Each framework provides `Error` and `Result<T>`. Implement `Debug`, `Display`
and `std::error::Error` or its core equivalent. Mark extensible public enums
`#[non_exhaustive]`. Use appropriate `From` conversions for `?`. Preserve causes through
`source()`, wrapping private causes behind opaque public errors. Give actionable diagnostics.
Exclude untyped public errors such as `String` and `anyhow::Error`. Expected recoverable
failures must never panic.

**Lifecycle.** Use an application context for shared application resources. Specialized
contexts borrow or wrap just what they need. State or authority justifies a context.
Keep stateless operations independent, avoid mandatory mutable globals and support headless
use where meaningful. Keep lower layers usable independently. Higher layers can provide
adapters or extension traits so the application framework never imports Asobi or gains
a field for every framework.

**Authority.** Linking, metadata and private status grant nothing. Operate only with
existing application authority. Contexts expose scoped capabilities and low-level APIs
accept explicit authorized handles where appropriate. Never acquire additional authority
implicitly. A missing capability yields a typed recoverable error when requested.
Unavailable optional capabilities must leave unrelated features usable. An offline game
can run without network, microphone or unrestricted filesystem access. Document requirements
even when no capabilities are needed. Metadata may describe them but cannot authorize them.

**Resources.** Provide a common loading API with explicit owner and lookup scope. Give
each application and framework a separate resource namespace. Support localized framework
resources, embedded essentials, framework assets, application bundle assets, shared system
resources and authorized user storage. Honor capabilities on every path. Avoid absolute
paths in framework code and working-directory dependencies. Support sharing large reusable
resources. Asobi owns game asset handles, caching and streaming.

**Linking.** The permanent model mixes statically linked Rust by default with shared
resources, IPC to existing services and justified dynamic libraries. Require a demonstrated
benefit for dynamic linking and a defined, versioned binary interface for independently
distributed binaries. Never assume native Rust ABI stability. Hide IPC and ABI details.
Avoid unnecessary service boundaries. The pilot retains static Rust executables and
requires no loader change.

## 5. Documentation, testing and releases

| Required deliverable | Experimental | Preview | Stable |
| --- | --- | --- | --- |
| README with usage, changelog, public rustdoc | Yes | Yes | Yes |
| Getting started, architecture overview, runnable example | Yes | Yes | Yes |
| Conceptual guides and applicable migration guides | Optional | Yes | Yes |
| Comprehensive examples | Optional | Optional | Yes |

Write public documentation for application developers and offline SDK use. Examples consume
only public APIs. Compile-test documentation examples wherever practical. Provide automated
tests at every stage. Test portable behavior on the host, including headless operation where
meaningful. Check new dependencies against Sumi targets. Require guest integration tests for
OS interactions, including capability enforcement. Production targets Sumi. Alternative host
production backends remain outside the initial scope.

Use independent semantic versions. Publish tested combinations as unified SDK releases with a
documented minimum Sumi OS version. Experimental APIs may break without a retention period.
Preview requires documenting breaks and has no mandatory retention period. Stable APIs preserve
compatibility within a major version. Deprecated frameworks remain maintained for migration
with a documented replacement or removal plan. Preserve existing Stable obligations through
deprecation.

For Stable APIs, justify and document breaking changes. Mark deprecations with compiler
warnings, version and migration instructions. Prefer compatibility aliases where practical.
Retain deprecated APIs for **two full subsequent SDK releases** before removal under a major
framework bump. An API deprecated in SDK 1.1 remains through 1.2 and 1.3 if those are the next
two releases. Only reviewed security or correctness exceptions may shorten these guarantees.
Assess old binaries separately. Aim to keep them running across OS upgrades. System protocol
and runtime compatibility require their own policies and tests.

## 6. Implementation handoff

> **Changed by the owner on 2026-12-23:** the private AI framework (`sumi-ai`) comes first and sets up the `frameworks/` workspace
> ([assistant design](2026-12-23-assistant-design.md) §4.6). Asobi is the second. Moving existing libraries still waits for the Asobi pilot.

### First milestone — Asobi

1. Establish the workspace and demonstrate discovery with Cargo metadata. Verify independent
   framework resolution and a consuming `user-std` build. Each workspace resolves its own lock
   even for path dependencies. Check affected locks for duplicate shared types, root workspace
   membership mistakes and dependency drift. Exercise the pinned Sumi toolchain, target,
   standard library overlay and runner on affected architectures.
2. Start Asobi as a public Experimental specialized framework. Use existing software rendering
   and standalone windowing. Make UI embedding via `AsobiView` optional. Keep `hecs` internal.
   Allow documented transitional use of `sumi-gfx`, `sumi-window`, optional `sumi-ui` and
   the current system client `user-std/sumi` as needed. Isolate legacy details and reuse
   canonical types. Record each edge, reason and expiry at replacement or conversion of the
   provider. Remove the edge or exception then. Build no placeholder frameworks.
3. Exercise independent scene worlds, shared application resources, ECS, animation and
   in-memory rendering on the host. A future focused check is
   `cargo test --manifest-path frameworks/Cargo.toml -p sumi-asobi`. Verify input, window
   presentation, denied capabilities and optional embedding in guests. Check standalone
   builds without UI. Supply small runnable examples and use **The Wanderer** as the
   flagship showcase. GPU support and completion of the showcase need not block adoption.
4. Record pilot findings and review necessary changes to this specification before broad
   conversion. Report commands, targets, outcomes, skips and outstanding risks.

### Migration — audit before moving code

For each candidate, inventory consumers, type ownership, dependencies and independent uses.
Evaluate consolidation first. Preserve existing behavior with focused baseline tests, migrate
consumers in reviewable increments and verify them before retiring old paths. These are
candidates, pending audit.

| Candidate | Starting point and constraint |
| --- | --- |
| Core and Foundation | Extract low-level APIs from `user-std/sumi` and shared primitives from their owners. Separate existing higher-level dependencies before introducing the façade. |
| Application | Evaluate `sumi-app` and `sumi-bundle` together for lifecycle, bundles and resources. |
| Window | Keep `sumi-window` usable without UI for games and custom rendering. |
| Graphics | Evaluate `sumi-gfx` and `sumi-glyphs` together. The existing `crates/sumi-graphics` owns low-level graphics contracts. Resolve the name collision explicitly before assigning the public package name. |
| UI | Audit `sumi-ui` for controls, layout, commands and accessibility. |
| Exchange | Audit the shared session protocols in `sumi-exchange` before deciding whether a separate public clipboard or data exchange API is justified. |

### Tooling and SDK

Introduce `cargo xtask frameworks` incrementally. Apply the same rules through review until
each check exists. During tooling adoption, update `AGENTS.md` to direct sessions creating or changing
frameworks to this specification.

- **Initial:** discover metadata, scaffold compliant sources, prelude, tests and docs with
  `new asobi`, and provide `list`, `info asobi` and `check`. Fail naming, metadata, structure,
  mandatory documentation and example violations.
- **Migration:** add `graph` and enforce layers, cycles, internal access and declared,
  unexpired exceptions. Violations fail validation. Warn on unused dependencies.
- **SDK:** add `docs`, `package` and compatibility analysis. Flag possible public API breaks
  for review. Generate the offline developer library and distributable bundles from Cargo
  sources. For example, `Asobi.framework/` contains generated `Framework.toml`, Cargo manifest,
  source, documentation, examples and applicable resources and internal crates. Resolve
  workspace inheritance and dependencies for consumers outside the checkout. Verify with a
  clean external consumer. Bundle generation is deferred until SDK distribution.
