# Writing Sumi documentation

Follow the [root workflow](../AGENTS.md) and the affected publication instructions.
The [documentation design](superpowers/specs/2026-12-20-sumi-documentation-design.md)
governs new publications. Apply the [plan](superpowers/plans/2026-12-20-sumi-documentation.md)
at the adopted phase. Check manually until the corresponding tools exist.

Keep existing documents and incoming links intact. Their own maintenance policies
continue to apply. Write new material separately. Never retrofit the schema onto
legacy documents, indexes, templates, instructions or source comments.

## Establish what the reader can rely on

- Check [invariants](invariants.md) by stable ID, approved design changes and the
  applicable plan. Verify actual behavior in source and on the stated target.
  Confine test claims to observed conditions. Cite approved, versioned Reference
  contracts for guarantees. Label proposals, experiments and history explicitly.
- When sources disagree, report the revision, claim, contract and reproduction to
  the owner. Identify a code or documentation defect, superseded decision or open
  question. Keep unresolved claims out of Current material. Require architectural
  review for invariant or contract changes. Correct the authority first, then
  reconcile tests, figures and guidance.
- Distinguish OS, SDK, framework, format, protocol and ABI versions. Use synthetic
  examples and redact personal paths, accounts and private data from evidence.

## Write and connect the page

Start with the reader's problem and define unfamiliar terms on first use. Put
warnings before risky actions. Use ordinary Markdown labels where useful
(design §3). Keep UTF-8 source readable offline with relative links and stable
lowercase hyphenated slugs without date prefixes.

Use the [templates](templates/README.md) and design §5 for exact fields and
status meanings. Match YAML identity to the unique topic path. List narrow
repository-relative sources including relevant tests, protocols and shared assets.
For `current`, record the full checked commit in `verified_at`. For simultaneous
code changes use the pre-change base and supply evidence for the exact delta in
review. Reassess changed dependencies and treat uncertain verification as pending.

Declare required topics for all seven publications in the subsystem manifest.
Justify exclusions and explicitly review scope reductions. Keep status on pages.
Link the same article from the publication in reading order and from the subsystem
landing page. Preserve authored introductions when refreshing inventory links.
Report missing topics to contributors without creating reader links.

## Check the result

- Follow design §4 and the shared template styles. Keep editable sources beside
  the topic in `assets/`. Use Mermaid for flows, precise SVG for layouts, LaTeX
  with defined variables for equations, named-build screenshots for UI and
  retained data and scripts for charts. Number and caption figures in order.
  Include image alt text and explain transitions in prose.
- Compare labels, values, units, arrows, states and screenshots against the
  article's revision. Check light, dark and grayscale readability without
  relying on color alone.
- Parse metadata and manifests, verify paths and source dependencies, walk both
  navigation routes offline and check links and assets. Run applicable builds,
  examples and failure cases. Record revision, target, commands, observations,
  skips and remaining risks under the root workflow.

## Close each milestone

Run both commands from the worktree root on the final revision of every
milestone, including code-only milestones. Both must pass before moving
to the next milestone. Record the revision and the two results.

```sh
cargo xtask docs check
cargo xtask docs build
```

Run the checks during review too. If a changed source leaves a topic
pending, use `cargo xtask docs stale` and compare its declared sources
with `verified_at`. Check the affected behavior, examples and figures.
Correct the guidance and record the full commit actually checked. If
that commit only becomes available when the code lands, finish the
milestone with a reviewed documentation update and rerun both commands.
Keep required topics and source mappings intact when resolving findings.
