# Add a topic

Use the [shared authoring rules](../AGENTS.md) and the target publication's
instructions. These examples illustrate a proposed file recovery slice only.
They register no subsystem and make no claim about available features.

1. For a new subsystem, copy [the introduction](subsystem/README.md) and
   [the manifest](subsystem/subsystem.toml) into `docs/subsystems/<id>/`.
   Match the manifest ID to the directory. For an existing subsystem, extend
   its record in place.
2. Declare required topic slugs once per publication in `[documentation]`.
   Keep all seven keys. For an inapplicable audience use `[]` and give a
   nonempty reason under the same key in `[exclusions]`. Review any reduction
   explicitly. Leave status on the pages and derive coverage from both inputs.
3. Copy [the page](page.md) to `docs/<audience>/<subsystem>/<topic>.md`.
   For the sample that would be `docs/internals/kurafs/file-recovery.md`.
   Replace the example fields and prompts. Use UTF-8, relative links and
   stable lowercase hyphenated slugs without date prefixes.
4. Add the page to the publication reading order and link the subsystem
   introduction from the [library](../README.md). List only existing pages on
   the landing page. Keep those links readable offline. Inventory generation
   is planned and must preserve the authored introduction.

## Topic front matter

Follow the [inventory contract](../superpowers/specs/2026-12-20-sumi-documentation-design.md#5-portable-source-and-inventory-contract).
Apply YAML only to new topic pages. Indexes, templates, instructions, source
comments and pre-existing documents are exempt.

| Required key | Check |
| --- | --- |
| `title`, `description` | Give each a nonempty string. |
| `audience`, `subsystem`, `topic` | Match the publication directory, subsystem ID and filename stem exactly. The triple must be unique. |
| `order` | Sort by nonnegative integer, then topic slug. |
| `sources` | List at least one existing repository-relative file or directory. End directory paths with `/`. Include relevant tests, protocols and shared assets. Prefer narrow paths. |
| `status` | Choose one value below. |

Reject duplicate keys, absolute paths, traversal and escapes from the repository.

- `draft` is work in progress.
- `current` is verified for the stated scope. Include `verified_at`.
- `needs-review` awaits reassessment.
- `historical` describes an earlier implementation.
- `deprecated` needs migration or removal guidance.

Optional `since` gives a quoted version in the publication's release line.
State other compatibility dimensions separately. Use the full checked Git
commit ID for `verified_at`. When code and prose land together, use the
pre-change base and record the exact reviewed delta and evidence in review.

## Figure example

Use consistent type and stroke weights, monospace identifiers and labelled
component boundaries. Draw flows with solid arrows and references with dashed
arrows. For state, pair blue with stripes and “shared”, orange with dots and
“changed”, gray with hatching and “unavailable”. Follow the
[illustration standard](../superpowers/specs/2026-12-20-sumi-documentation-design.md#4-illustrations-as-engineering-assets)
for medium, source retention and accessibility checks.

```mermaid
flowchart LR
    reader[Reader] --> library[Library index]
    library -.-> publication[Publication index]
    publication -.-> article[Topic page]
```

**Figure 1. Finding an article by audience.** The reader opens the library
index, follows its link to a publication and chooses a topic from that
publication's reading order.
