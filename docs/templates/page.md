---
title: How a saved file survives an edit
description: Trace a file from a retained root through a live write.
audience: internals
subsystem: kurafs
topic: file-recovery
status: draft
order: 40
sources:
  - crates/sumi-kurafs/
  - crates/sumi-kurafs-serve/src/versions.rs
  - docs/invariants.md
# Optional example only
# since: "1.0"
---

# How a saved file survives an edit

<!-- Replace this draft with the reader's question, prerequisites and goal.
Adapt the headings to the audience. -->

## Model

Define the terms and introduce the smallest concrete example.

## Worked example

Trace the initial state, action and observable result. Explain what happens
on failure and how the reader can recover. Include a text equivalent for
each figure.

## Evidence and limits

Connect claims to specific invariants, symbols and tests. State the target,
version and limits of the observations. Link to the next useful topic.
