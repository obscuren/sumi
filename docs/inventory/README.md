# Documentation adoption audit

[Legacy gaps](legacy.toml) records the first outstanding publication topics for
existing Sumi components at the Phase 1 revision. A gap means that the reader
still lacks a verified topic in the new library. Existing guides and tests can
provide valuable evidence even when a topic is missing. For example, start with
the [Kura operator guide](../kura.md) when researching recovery.

## How to reproduce the audit

1. At the recorded revision, group the [system](../../Cargo.toml) and
   [standard library](../../user-std/Cargo.toml) workspace members by the
   behavior they own. Include standalone programs such as [Fude](../../fude/Cargo.toml).
2. Check [early services](../../user/conf/services.conf),
   [system services](../../user/conf/services-system.conf), the
   [rescue configuration](../../user/conf/rescue.conf) and driver configurations
   against their implementing components. Group related clients, daemons and
   tests with their subsystem.
3. Identify concrete reader questions from the [invariants](../invariants.md)
   and [approved designs](../superpowers/specs/). Each owner's sources provide
   starting points for that investigation. They do not establish an API contract.
4. Look for each topic at `docs/<audience>/<id>/<topic>.md`. Count a draft as
   pending. The two framework drafts describe design work, including a proposed
   pilot. Their presence conveys no framework release.

## Review a change

Each entry identifies one outstanding obligation by subsystem, audience and
topic. This is a bounded adoption list. An omitted audience has no recorded
legacy allowance here. It still needs an explicit decision in a
[full subsystem manifest](../templates/subsystem/subsystem.toml).
Keep page status in the article. Keep missing topics out of reader navigation.

Require explicit review of every baseline change. Preserve the adoption revision.
When closing a gap, retain the obligation in the subsystem manifest, verify the
article and remove its exact legacy entry. Remove empty lists and owners.
Explain any scope reduction separately. Never exchange one gap for another,
add new obligations to this allowance or use historical debt to block unrelated
changes. Follow the [implementation plan](../superpowers/plans/2026-12-20-sumi-documentation.md)
for later subsystem adoption.

## Run the checks

From the repository root, use the pinned host toolchain. These commands
need no guest, disk image, reader application or publication service.

```sh
cargo test -p xtask --lib docs
cargo xtask docs coverage
cargo xtask docs coverage kurafs
cargo xtask docs missing
cargo xtask docs affected --base HEAD
cargo xtask docs stale
cargo xtask docs check
cargo xtask docs build
```

- **Coverage** groups required topics by publication, including recorded
  legacy debt. It reports verified, pending and missing topics separately
  from justified exclusions. **Missing** lists absent articles only.
- **Affected** compares a commit with the working tree, including staged
  changes and untracked, nonignored files. Use the milestone base instead
  of `HEAD` for a series of commits. Assess unmapped paths manually.
  A rename appears under both names. A file source matches exactly and a
  directory source matches descendants.
- **Stale** reports changed dependencies since each checked revision,
  inaccessible history and explicit requests for review. A comment-only
  edit can trigger this report. Recheck the claim and record evidence for
  the exact change. The tool cannot read review decisions and continues
  to flag differences until the baseline is updated. Neither report
  modifies articles. An unavailable explicit comparison base is an error.
- **Check** fails for malformed inventory, invalid sources, broken navigation
  or a new required slot without a verified article. A draft can be inspected
  with the reports before completion. Compare baseline edits against the
  reviewed parent before committing. The working tree check uses `HEAD`.
  Once committed, changes to obligations still require human review.
- **Build** runs the checks and writes a local Markdown reading index and
  seven publication indexes to a fresh directory under `target/docs/`.
  Open the printed README in place. The indexes link back to this checkout
  and identify its base revision. They are local previews, unsuitable for
  release or distribution.

The offline checks follow relative Markdown links and headings, check image
alt text, common image signatures and SVG structure, parse Rust and TOML
examples and check Mermaid declarations and bodies. Review raw HTML and
external references separately. Reproduce examples and inspect rendered
figures on the target before claiming accuracy. The tool executes no article
code and makes no network requests.

## Refresh subsystem links

Follow the [templates](../templates/README.md) to create the manifest and
write the landing page. Link it from the library and add existing articles
to their publication reading order, directly or via a series README.
Run `cargo xtask docs generate` and inspect the resulting diff before staging.

This command updates registered subsystem READMEs only. It appends a block
if none exists. To position it within the introduction, put the following
markers on separate lines. Keep authored material outside the pair.

```markdown
<!-- sumi:topics:start -->
<!-- sumi:topics:end -->
```

Commit the generated links with the articles. Repeating generation on
unchanged inputs leaves the files intact. Missing topics appear only in
reports. The adoption audit alone does not register a subsystem.
