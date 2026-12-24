# Sumi Contributor Guide

To prepare a change for review, collect the intended behavior and the
evidence that would demonstrate it.

1. Read [Get involved](../../README.md#get-involved) and the
   [repository workflow for Codex](../../AGENTS.md).
2. Find the relevant [design](../superpowers/specs/) and
   [milestone](../superpowers/plans/). Use the [invariants](../invariants.md)
   to locate implementation paths and regression checks.
3. Identify affected readers. Use the [writing instructions](../AGENTS.md)
   and [templates](../templates/README.md) for new pages.
4. Run the affected checks. For a worked example of reporting the build,
   target and limits, see [graphics validation](../graphics-validation.md).

## File recovery

[Change file recovery without losing a concurrent edit](kurafs/file-recovery.md).

## Independent recovery

[Test the recovery permission boundary](kurafs/independent-recovery.md).

## Space and storage alerts

[Test space attribution and alert delivery](kurafs/space-and-alerts.md).

## KuraFS qualification

[Add a KuraFS qualification case](kurafs/qualification.md).

## Networking

[Change networking without widening who can reach what](networking/networking-changes.md).
The same page covers [whom programs trust for `https`](networking/networking-changes.md#change-whom-programs-trust).

## Language models

[Change the protocol of `/svc/llm`](assistant/changing-the-protocol.md).

[All Sumi documentation](../README.md)
