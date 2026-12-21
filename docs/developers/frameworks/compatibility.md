---
title: Review a framework change for compatibility
description: Decide when a caller must migrate and which release can remove an API under the framework design.
audience: developers
subsystem: frameworks
topic: compatibility
status: current
order: 40
sources:
  - docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md
verified_at: "bc7537295d4d7a372d1db204a069a9d853379133"
---

# Review a framework change for compatibility

Suppose you want to rename a public method. When can you delete the old
spelling? First check the current maturity and any Stable obligations.
Then check which SDK releases carried the deprecation.

This is a worked review of the [framework design](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md).
The [Asobi pilot](asobi.md) is proposed as public and Experimental. There
is no Asobi crate to migrate yet. This exercise needs only the design.

## Identify the promise

Read the framework's own semantic version and stability in its package
manifest. A public API is available to application authors under its stated
policy. Private frameworks and implementation crates offer them no such
promise. Seek architectural review for breaking public changes, deprecation
or promotion to Stable in addition to the usual change reviews.

| Maturity | What a caller can expect from the rename |
| --- | --- |
| Experimental | The old spelling may disappear without a retention period. Check the changelog before updating. |
| Preview | The author must document the break. There is no mandatory retention period. |
| Stable | Callers keep source compatibility within the major version. Removing the old spelling also requires the deprecation period below. |

## Count releases, then check the major version

Consider an illustrative Stable framework at version 2.4.0. Justify and
document the break. Keep the old spelling as a forwarding alias where
practical. Give callers a compiler warning with the deprecation version
and migration instructions. Test both spellings against the same input.

1. SDK 1.1 ships the warning. This release starts the clock.
2. SDK 1.2 and 1.3 are the next two full releases. Keep the old call
   working in both, even if several framework patches ship in between.
3. For the next SDK, reject removal if the framework is still at 2.x.
   A reviewed move to 3.0.0 could now remove it. A major bump during the
   waiting period alone would have been too early.

Only a reviewed security or correctness exception can shorten the guarantee.
Deprecating the whole framework preserves existing Stable obligations.
Maintain it for migration and publish a replacement or removal plan.

## Check the consumer separately

An SDK release groups tested framework versions and specifies a minimum
Sumi OS version. Record all three dimensions when reproducing a failure.
Rebuild a small caller against the proposed combination and compare it with
the old one. If a shared type stops matching, check for duplicate crate
instances before changing the caller. See [Testing](testing.md).

Run the previously built application separately on the upgraded OS. A
successful rebuild says nothing about that binary's runtime or protocol
compatibility. The pilot plans static Rust linking. Independently distributed
dynamic libraries need a defined, versioned binary interface. Never assume
a stable native Rust ABI.
