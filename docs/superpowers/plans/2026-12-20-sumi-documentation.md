# Sumi documentation implementation plan

**20 December 2026 · Seven phases · Planned work**

Use the [documentation design](../specs/2026-12-20-sumi-documentation-design.md)
as the contract. Begin with phase 1. Each phase depends on acceptance of the
previous phase. The commands below are implementation targets unless already
present. This plan creates no tooling, publishes nothing and selects no generator.

Keep every existing document in place and unchanged. Write new material separately.
Use existing documents as research leads and check claims against the implementation,
tests and [invariants](../../invariants.md). Distinguish shipping behavior from approved
designs, experiments and historical rationale. Carry the existing review workflow
through every phase.

## 1. Establish the hierarchy, templates and instructions

**Scope.** New documentation paths, scoped instructions and the four Sumi roles.
Start by recording the base, worktree state, tracked documents, existing instruction
discovery and role definitions. At the planning baseline, root `AGENTS.md` and
`.codex/agents/` are untracked local inputs. Preserve their contents. Coordinate
ownership before integrating any edits or adding these paths to version control.
Do not stage unrelated local instructions.

- [ ] Create `docs/README.md` and seven publication README files with reading
  order. Serve six audiences plus a shared reference publication. Use the
  seven directory names as audience keys in metadata and tooling.
- [ ] Create templates under `docs/templates/` for pages and subsystem records.
  Show how to add `docs/<audience>/<subsystem>/<topic>.md` and
  `docs/subsystems/<id>/{README.md,subsystem.toml}`. The README orients a
  contributor and points to the audience pages. Keep the requirements in TOML.
- [ ] Cover YAML `title`, `description`, `audience`, `subsystem`, `topic`, `status`,
  `order` and `sources`. Include optional `since` and explain `verified_at`,
  required for `current`. Use repository-relative file paths and trailing slashes
  for source directories. Show `draft`, `current`, `needs-review`, `historical`
  and `deprecated` in the authoring guidance.
- [ ] In root instructions require an impact assessment even for code-only
  assignments. Identify affected readers and pages, update them or explain
  omissions with evidence. Require explicit discovery from the repository root
  through `docs/AGENTS.md` to each affected audience's `AGENTS.md` from any
  starting directory. Put shared writing, accuracy, metadata, diagram and
  validation rules in the docs file. Keep only audience-specific differences
  in each child.

| Child under `docs/` | Local instruction |
| --- | --- |
| `users/` | Lead with the reader's goal, safe defaults, observable results and recovery from mistakes. |
| `developers/` | Document supported interfaces, prerequisites, runnable examples and failures. |
| `administration/` | State authority, operational impact, verification and rollback limits. |
| `internals/` | Teach the model step by step with invariants, diagrams and worked examples. |
| `contributing/` | Show how to change and test the subsystem safely. |
| `engineering/` | Give reproducible procedures with environment, controls, measurements, failure criteria and cleanup. |
| `reference/` | Give precise syntax, fields, defaults, limits and failure meanings. |

- [ ] Extend the corresponding `.codex/agents/*.toml` instructions.
  `sumi_implementer` updates affected pages and explains omissions.
  `sumi_verifier` independently checks claims and exercises examples.
  `sumi_spec_reviewer` checks audience coverage and contract completeness.
  `sumi_quality_reviewer` checks correctness, clarity and maintenance burden.
  Preserve role boundaries, tier selection and independent review requirements.

**Gate.** Parse template examples and all role TOML. Trace instruction discovery
from root, an unrelated source directory and each audience. Rehearse a code
change and a documentation-only change. Confirm the same applicable instructions
and no changes to legacy documents.

## 2. Build the documentation inventory and checks

**Scope.** Wire `xtask/src/main.rs` to a focused docs module with fixtures.
Keep parser dependency and lockfile changes under one owner. Start with failing
fixtures for each command. Use one inventory across commands.

- [ ] Parse `[subsystem]` id, name and description. Require all seven keys in
  `[documentation]`, each listing required topic slugs. An empty array requires
  a matching reason in `[exclusions]`. Test omitted audiences, duplicates,
  unjustified exclusions, malformed YAML, inconsistent paths and invalid sources.
- [ ] Implement `cargo xtask docs check`, `cargo xtask docs coverage`,
  `cargo xtask docs coverage kurafs` and `cargo xtask docs missing`. Compare
  required slots with actual pages. Distinguish missing, incomplete, explicitly
  excluded and verified work. Keep legacy gaps visible separately from new
  violations. Prevent new debt from disappearing into the legacy baseline.
  At adoption, inventory existing subsystem owners from manifests, services,
  invariants and approved designs. Record an explicit list of legacy gaps
  by subsystem, audience and topic at the baseline revision. Require review
  to change that list. Ratchet it down as gaps close. A new required gap
  must fail the completion check even if an unrelated gap was closed.
- [ ] Implement `cargo xtask docs stale` and
  `cargo xtask docs affected --base <rev>`. Test exact files, directory
  boundaries, renames, deletions, unrelated changes and unavailable revisions.
  Compare sources against the full source revision in `verified_at`. Record
  separately how proposed source changes were checked against that base.
  Never require a page to contain its own future commit hash. Flag changes
  for human assessment without rewriting text, dates or status.
- [ ] Generate subsystem links from the inventory. Check in readable navigation
  for both routes. Test repeat generation, preservation of authored introductions,
  exclusion of missing pages and an offline walk from each index.
- [ ] Give `cargo xtask docs build` a reproducible local validation path.
  Keep output isolated from sources. Exercise links, diagrams, examples and
  navigation without committing to a publication engine.

**Gate.** Run `cargo test -p xtask --lib docs` with the new tests and each command
against known complete and broken fixtures. Compare deterministic inventories,
diagnostics and exit behavior. Demonstrate a legacy gap, a newly introduced gap
and a changed source whose page remains accurate after review.

## 3. Pilot KuraFS file recovery

**Scope.** Register `docs/subsystems/kurafs/`. Require `file-recovery` for all
seven audiences. Start from [Kura](../../kura.md), the
[interactive recovery plan](2026-12-15-sumi-kura-stage5-m-restore-plan.md),
`user-std/tools/src/bin/kura/restore.rs`, `user-std/sumi-recovery/` and
`crates/sumi-kurafs/src/recovery.rs`. Trace client, service and library before
marking claims current.

- [ ] In `docs/users/kurafs/file-recovery.md`, walk through `kura restore note`,
  selecting a saved version, reviewing **Restore as a copy**, confirming and
  inspecting the sibling. Capture real screenshots with synthetic data on
  a named build. Show cancellation. Explain that exact folder
  replacement removes live-only entries before describing that option.
- [ ] Give developers a verified workflow within the supported API. Where only
  internal clients exist, document the boundary and available alternatives.
  Give administrators the authority,
  space and undo constraints, and reference readers the command grammar,
  identifiers, preview, result lookup and failures. Check why a past receipt
  cannot establish that an undo point still exists.
- [ ] Write textbook-style internals. Introduce live and saved trees, illustrate
  a review and a changed target, then explain validation, preservation,
  application and outcome lookup. Draw a worked before/after tree with a saved
  file, a changed live file and a live-only sibling. Show copy, exact replacement
  and default merge separately. Verify each resulting name and content.
- [ ] Illustrate the saved bytes of `note` and a subsequent edit in a precise
  SVG under `docs/internals/kurafs/assets/`. Check shared and new blocks,
  the commit boundary and observations after interruption on both sides
  against K1 and recovery tests. Distinguish item recovery from pool rewind.
  Supply a numbered caption and text equivalent. Inspect light, dark and
  grayscale rendering. Trace concurrency, failure handling and costs.
- [ ] Trace the affected paths and regression tests for contributors. Give
  engineering readers a reproducible interrupted-write experiment using the
  simulated disk in `crates/sumi-kurafs/src/sim.rs`. Record the initial state,
  fault point, results after reopening, pass criteria and cleanup. Include
  fresh review, undo and handling uncertain outcomes in the test matrix.

**Gate.** Run the focused recovery checks from the linked plan. Exercise the
illustration, cancellation and unavailable undo on disposable guest disks with
isolated accounts. Never touch personal pools. Compare screenshots or diagrams
and command output with observations. Require seven reviewed pages, complete
pilot coverage and a successful local build.

## 4. Pilot framework development with Asobi

**Scope.** Register `docs/subsystems/frameworks/`, justify exclusions and create
the required pages, starting with `docs/developers/frameworks/asobi.md`.
Follow the [framework design](../specs/2026-12-20-sumi-frameworks-design.md).

- [ ] Recheck the checkout. The planning baseline lacks a `frameworks/`
  workspace. Separate the proposed Asobi pilot from available APIs. Explain
  admission, workspace ownership, dependencies, capabilities, tests and review.
- [ ] Create separate developer topics for framework architecture, creating a
  framework, conventions, compatibility and testing. Link the Asobi walkthrough
  to those pages. Keep the framework's own guides and rustdoc with the crate.
- [ ] Show the proposed direct `sumi_asobi` import before the future `sumi`
  façade. Track legacy dependencies, optional UI and internal ECS ownership.
  Avoid assuming completed conversions or requiring SDK packaging.
- [ ] Map claims to actual source as implementation lands. Compile examples
  with the public crate and test standalone and optional UI configurations
  when available. Run guest checks for OS interactions.

**Gate.** Verify metadata, coverage, links and build. Keep unimplemented examples
clearly labeled and pending validation. Record unavailable checks and revisit
when the pilot lands. Documentation acceptance conveys no framework release.

## 5. Refine both pilots

- [ ] Compare both inventories, audience overlap, time to find an answer,
  misleading stale reports and gaps missed by tooling. Rehearse a source
  rename and a feature change using fixtures.
- [ ] Adjust templates, diagnostics, scoped guidance and pilot pages together.
  Review contract changes explicitly. Re-run discovery, focused tests and both
  coverage reports.

**Gate.** A fresh contributor can add a topic and account for every audience.
Both pilots still pass applicable checks. Record open implementation gaps.

## 6. Expand incrementally

- [ ] Inventory remaining subsystems by reader impact, risk and rate of change.
  Adopt one bounded subsystem at a time. Assign an owner, declare requirements,
  write separate pages and record verified sources.
- [ ] Run affected, missing, stale, coverage, check and build for each batch.
  Reproduce examples and compare new and legacy debt against the previous batch.

**Gate.** Each batch has reviewed coverage and justified omissions. Preserve
existing documents, paths and historical context throughout.

## 7. Publish from one source

- [ ] Evaluate generators against both pilots before choosing one. Produce the
  website, offline SDK documentation, native help, PDF and EPUB from the same
  inventory. Keep release-tag snapshots separate from development output.
- [ ] Build a tagged fixture and a changed development revision independently.
  Publish a corrected fixture under its own identifier and prove the original
  bytes remain unchanged. Exercise the version selector, native reader and
  application help links with the network disabled for offline artifacts.
  Check version labels, cross-links, search where available, offline navigation,
  diagram alternatives, print pagination and EPUB reflow.

**Gate.** Demonstrate reproducible builds, no development leakage into release
artifacts and usable disconnected formats. Review publication separately.

## Handoff after every phase

Record the base and candidate, changed paths, audience decisions, commands,
observed results, skips, remaining debt and next bounded task. Include guest
configuration when relevant. Obtain the repository's required verification
and reviews before committing. Never count future commands as executed evidence.
