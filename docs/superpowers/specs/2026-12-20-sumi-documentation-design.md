# Sumi documentation architecture

20 December 2026 · Decisions for the [implementation plan](../plans/2026-12-20-sumi-documentation.md)

A reader who lost a paragraph in a file should find the recovery steps directly. A reader
investigating why a saved version survived a crash should find the storage mechanism and
its evidence. Both paths should start at the same KuraFS landing page.

This standard governs new publications. The paths, metadata and commands below describe
planned implementation. **Preserve all existing documentation in place and in its current
form.** Add separate, purpose-written documents. Keep Superpowers, invariants, operator
guides, measurements, screenshots, source comments, porting notes and incoming links.
No bulk moves, rewrites, redirects or retroactive front matter. The existing documents
remain available to their readers and continue under their own maintenance policies.

## 1. Navigation and readership

Use two routes to a single copy of each article. A reader starts at `docs/README.md`,
chooses a publication or looks up a subsystem. Each publication has a `README.md` with
a reading order. Each `docs/subsystems/<id>/README.md` introduces its subject, links
to the relevant publication pages and points to underlying contracts, evidence and
engineering history. Generate the audience links from the inventory. Preserve the authored
introduction when refreshing links. Commit readable navigation so browsing works offline
without a generator. Keep missing topics in contributor reports, out of reader links.

Write for six audiences. The seventh publication is a shared lookup resource. The last
column defines the first cross-audience exercise, recovering a file named `note`.

| Publication and directory under docs | Reader and writing standard | What the recovery page answers |
| --- | --- | --- |
| Sumi User Guide · `users/` | Assume basic computer skills. Give short steps, real screenshots, expected results and a safe way back. | How can I inspect an earlier copy without losing today's edits? |
| Sumi Developer Library · `developers/` | Assume programming experience. Teach one supported task with idiomatic, tested examples and error handling. | What can an application request, and what happens if access is denied? |
| Sumi Administration Guide · `administration/` | State prerequisites, required authority, scope, risks, checks and fallback before changing state. | What history is available, what consumes space and what can prevent recovery? |
| Sumi Internals · `internals/` | Assume systems programming knowledge. Explain mechanisms, reasoning and evidence from first principles. | How can two versions share unchanged blocks while preserving the old bytes? |
| Sumi Contributor Guide · `contributing/` | Trace owners, extension points, invariants, review requirements and regression tests. | Where would I change recovery behavior and which contracts must survive? |
| Sumi Engineering Handbook · `engineering/` | Give a reproducible procedure, environment, controls, observations, failure criteria and cleanup. | How can I reproduce an interrupted write on disposable storage? |
| Sumi Technical Reference · `reference/` | Give exact, version-scoped definitions, units, preconditions, errors and limits. | Which identifiers, results and visibility rules apply to this operation? |

Application and framework authors share the Developer Library. Platform-wide topics such
as frameworks can have their own inventory ID. Keep framework-local concepts, examples
and Rust API detail with their owners under the [framework standard](2026-12-20-sumi-frameworks-design.md).
Link from platform guides. An internal client crate alone does not establish a supported SDK.

## 2. Authority and accuracy

| Question | Authority to consult |
| --- | --- |
| What must always hold? | [Invariants](../../invariants.md), using their stable identifiers |
| What design was approved? | Applicable design decisions, including later approved changes |
| What work was scheduled and what constitutes acceptance? | The relevant implementation plan |
| What actually runs? | Source at the stated revision and observed behavior on the stated target |
| What was demonstrated? | Tests and recorded evidence, within their tested scope |
| What may a caller rely on? | Approved published contracts in Reference, with applicable versions |
| How does it work or how do I use it? | Internals explains mechanisms. Developer, user and administration guides describe supported practices. |

When sources disagree, record the affected revision, claim, contract and reproduction.
Classify the discrepancy as a defect in code or documentation, a superseded decision or
an unresolved question. Route it to the owner. Changing an invariant or approved contract
requires explicit architectural review. Correct the authoritative source first, then reconcile
tests, illustrations and affected guidance. Keep unresolved claims out of Current material.
Never infer guarantees from a passing test, normalize a bug, invent a missing interface,
weaken an invariant or decide architecture through prose. Label proposals and historical
behavior explicitly. Redact personal paths, account details and private data from evidence.

## 3. Chapters and editorial conventions

Start with the problem the reader faces. In Internals, explain the general concept before
showing Sumi's mechanism. Define unfamiliar terms at first use. A substantial chapter
normally follows this sequence. Combine or omit inapplicable parts.

1. State the question, prerequisites and learning objectives. Give a concrete motivating example.
2. Establish the background, constraints, architecture, ownership and relevant data structures.
3. Trace an algorithm or interaction with actual values. Explain transitions, concurrency,
   lifetimes, failure handling and recovery. Relate each guarantee to its invariant and evidence.
4. Explain cost, measured limits, alternatives and the reasons for the chosen design.
   Distinguish derived complexity from measured performance.
5. Summarize what the example established. Point to implementation paths and symbols,
   related chapters, standards, papers or further reading where useful.

Add persistence, on-disk layouts and crash boundaries for storage. Cover page tables and
fragmentation for memory, fairness and starvation for scheduling, ordering, transfer and
cancellation for IPC, registers, interrupts and DMA for drivers, trust and authority for
security, and pipeline synchronization and buffer ownership for graphics.

For example, trace `note` from its saved bytes through a live edit. Label shared and new
blocks, identify the commit boundary and show what a reader can observe after interruption
on each side. Check the actual recovery path against K1 and related guarantees. Distinguish
recovery of an item from a whole-pool rewind. A diagram of the ideal path alone is insufficient.

Use ordinary Markdown paragraphs or blockquotes with bold labels where helpful.
**Concept** introduces a principle. **Example** demonstrates it. **Design decision**
explains an approved choice. **Invariant** links to a guarantee. **Implementation** locates
code. **Note** gives context. **Warning** precedes a risky step. **Experiment** gives a
reproducible exercise. **Further reading** points to additional material. Use only the
elements that help the reader. Keep task guides short and reference entries easy to scan.

## 4. Illustrations as engineering assets

| Subject | Preferred source |
| --- | --- |
| Architecture, sequences, state transitions | Mermaid in fenced blocks |
| Bit ranges, memory, disk structures and algorithm steps | SVG with precise dimensions, offsets, units and direction |
| Equations | LaTeX with variables defined in prose |
| Interface walkthroughs | Screenshots of the named build with synthetic data |
| Measurements | Charts generated from retained data and scripts with target, workload and units |

Keep assets beside their topic in an `assets/` directory. Retain editable originals and,
where practical, a reproducible generator for complex SVGs. Use shared styles and examples
under `docs/templates/`. Use consistent type and line weights, monospace for identifiers,
labelled boundaries for components, solid arrows for flow and dashed arrows for references.
Use the same labeled colors and patterns for shared, changed and unavailable state across
figures. Mark addresses, block numbers and byte order explicitly where relevant. Check
contrast in light and dark themes and in grayscale. Never rely on color alone.

Number figures within chapters in reading order. Give each a descriptive caption and a
text equivalent, including alt text for images. Explain the key transition in prose for
readers without a renderer. Verify arrow direction, states, labels, numeric examples and
screenshots against the same implementation revision as the surrounding text.

## 5. Portable source and inventory contract

Use UTF-8 Markdown, relative links and stable lowercase hyphenated slugs without date
prefixes. Keep content readable in the repository. No publisher-specific components are
required. Apply YAML front matter to new topic pages at
`docs/<audience>/<subsystem>/<topic>.md`. Indexes, templates, agent rules, source
comments and pre-existing documents are outside this schema. This draft illustrates
`docs/internals/kurafs/file-recovery.md`.

```yaml
---
title: How a saved file survives an edit
description: Trace a file from a retained root through a live write.
audience: internals
subsystem: kurafs
topic: file-recovery
status: draft
order: 40
sources:
  - crates/sumi-kurafs/src/
  - crates/sumi-kurafs-serve/src/versions.rs
  - docs/invariants.md
---
```

All shown keys are required. Title and description are nonempty strings. Use the directory
keys in section 1 for audience. The three path fields must match the path and identify one
unique article. Sort by nonnegative integer order, then slug. Sources are a nonempty list
of existing repository-relative files or directories ending in a slash. Prefer narrow
dependencies. Reject absolute paths, traversal, escapes and duplicate keys. Include relevant
protocols, tests and shared assets when changes there could affect a claim.

Optional `since` is a quoted version in the publication's release line. Label other
compatibility dimensions explicitly in the article. `verified_at` records a full Git commit
ID for the checked source baseline and is required for Current. Use the pre-change base
when code and docs land together. Record the exact reviewed source delta and verification
evidence in the change review. Never require a commit to contain its own hash.

| Status value | Meaning |
| --- | --- |
| `draft` | In preparation |
| `current` | Verified for the stated scope |
| `needs-review` | Accuracy requires reassessment |
| `historical` | Describes an earlier implementation |
| `deprecated` | Covers functionality being retired, with migration or removal guidance |

Each subsystem declares required topics in `docs/subsystems/<id>/subsystem.toml`.
This sample covers the pilot slice only. Extend it as the full inventory is audited.

```toml
[subsystem]
id = "kurafs"
name = "KuraFS"
description = "Sumi's persistent filesystem"

[documentation]
users = ["file-recovery"]
developers = ["file-recovery"]
administration = ["file-recovery"]
internals = ["file-recovery"]
reference = ["file-recovery"]
contributing = ["file-recovery"]
engineering = ["file-recovery"]
```

Require all seven keys, each with a unique list of topic slugs. An empty list means
inapplicable and requires a nonempty reason under the same key in `[exclusions]`.
Omission is an error. Review reductions in scope explicitly. The manifest declares
obligations. Pages supply their status. Compute coverage from both, never from a second
manually edited matrix.

## 6. Maintenance, evidence and enforcement

Every milestone inventories affected audiences before editing. Include new, changed,
deleted and renamed sources, both sides of a rename, examples and figures. For changed
behavior, update affected pages and check links, accuracy, examples and diagrams together.
For unchanged behavior, record what was checked and why no prose changed. Unmapped paths
still need human assessment. Track legacy gaps independently. A new subsystem cannot
claim completion with missing required topics. Do not silently drop obligations or prevent
unrelated work solely because of the recorded backlog.

The future `cargo xtask docs` interface has these responsibilities.

| Subcommand | Required result |
| --- | --- |
| `check` | Validate structure, schema, identities, paths, navigation, links and assets. Report actionable errors by path. |
| `coverage [subsystem]` | Report required topics and audience totals, filtered if requested. Show verified, partial or pending, missing and inapplicable separately. |
| `missing` | List absent required pages, including legacy debt. |
| `affected --base <rev>` | Compare the candidate with the named base. Report source matches and unmapped changes for impact review. |
| `stale` | Flag affected verified articles since their recorded baseline, unverifiable history and explicit review requests. |
| `build` | Produce selected publications and indexes outside authored sources, with revision and edition information. |

A changed source triggers review. It does not prove a page wrong. Treat stale candidates
as pending until evidence resolves them. A reviewer can clear a false positive by recording
the checked source revision in metadata or by supplying review evidence for that exact
delta. Without accessible evidence, conservatively flag it again. A missing page is missing
even if another audience covers the topic. Draft, historical or deprecated material cannot
alone satisfy a current obligation. Schema checks cannot certify technical truth.

### Agent discovery

Root `AGENTS.md` must direct every coding session to assess impact, read the relevant
guidance even when starting outside docs, and report verification or justified omissions.
`docs/AGENTS.md` applies common editorial and accuracy rules with explicit scope for
legacy material. Each of the seven publication directories adds its own `AGENTS.md`
containing audience-specific requirements only. Keep this specification authoritative.

The implementer updates affected pages. The verifier reproduces examples and checks
claims against source. The specification reviewer checks coverage and decisions.
The quality reviewer checks accuracy, clarity, consistency and maintenance risks.
Extend existing role files without weakening existing tier, independence, test or commit
rules. Scope these instructions to future work under the implementation plan.

## 7. Editions and adoption

Maintain one source tree. Build Development from a named revision of `main`. Publish
immutable OS and SDK editions from their respective release tags. Identify corrections
separately, retain the original edition and record the source and correction revisions.
Make version selection explicit online and pair offline material with the corresponding
release. Distinguish OS, SDK, framework, disk-format and protocol or ABI versions.
Never infer one from another. A book may select a release or a recorded development
revision. Keep search, links, citations and examples scoped to the selected edition.

Target an online library, offline native reader, SDK documentation, contextual help,
printable PDF and EPUB. Keep contributor-only history outside reader editions by default.
Verify navigation and accessible fallbacks without network access. Choose a generator
after the pilots demonstrate the source requirements.

Roll out instructions and templates first, then inventory and validation. Complete the
KuraFS file-recovery slice across all seven publications before expanding the filesystem
manual. Use Asobi to test the framework author experience. Reassess both pilots before
scaling to other subsystems and building publication tooling. The
[plan](../plans/2026-12-20-sumi-documentation.md) defines acceptance and handoff.
