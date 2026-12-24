# Frameworks

To try a shared Rust type today, pass a rectangle from
[Kami to the graphics library](../../developers/frameworks/README.md#follow-one-type-through-kami).

The first framework is [`sumi-ai`](../../../frameworks/ai/README.md), with which Sumi's own
programs ask a language model. It is private and set up the workspace at
[`frameworks/Cargo.toml`](../../../frameworks/Cargo.toml). See
[how to use it](../../developers/assistant/using-sumi-ai.md).

To design a framework, start with Asobi below. It will be the second framework and the first
public one, and has no crate in this checkout. Page status describes review of the design
guidance. Asobi's imports and guest tests still await implementation.

## Framework design guides

<!-- sumi:topics:start -->

- developers · [Review the proposed Asobi pilot](../../developers/frameworks/asobi.md) (current)
- developers · [Review a proposed framework dependency graph](../../developers/frameworks/architecture.md) (current)
- developers · [Creating a Sumi framework](../../developers/frameworks/creating-frameworks.md) (draft)
- developers · [Framework conventions](../../developers/frameworks/conventions.md) (draft)
- developers · [Review a framework change for compatibility](../../developers/frameworks/compatibility.md) (current)
- developers · [Plan framework tests with Asobi](../../developers/frameworks/testing.md) (current)

<!-- sumi:topics:end -->

## Check the design against the checkout

The [framework specification](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md)
sets the admission and release rules. Compare its pilot dependencies with
[the workspace of today's libraries](../../../user-std/Cargo.toml) and the
[window client](../../../user-std/sumi-window/Cargo.toml).
When the pilot lands, look in its crate for runnable examples and public
Rust API documentation. The [documentation plan](../../superpowers/plans/2026-12-20-sumi-documentation.md#4-pilot-framework-development-with-asobi)
lists the checks to repeat then.

[Developer Library](../../developers/README.md) · [All documentation](../../README.md)
