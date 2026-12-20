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
