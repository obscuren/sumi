# Sumi documentation

Choose a reading path or jump to a subsystem. These indexes point into the
existing guides and engineering records. Check the revision and target in a
report before applying its conclusions to another build.

## Choose a reading path

| I want to… | Start here |
| --- | --- |
| Use the desktop and find my files | [Sumi User Guide](users/README.md) |
| Write a Rust application or design a framework | [Sumi Developer Library](developers/README.md) |
| Manage storage and check pool health | [Sumi Administration Guide](administration/README.md) |
| Understand how a component works | [Sumi Internals](internals/README.md) |
| Make a change and prepare it for review | [Sumi Contributor Guide](contributing/README.md) |
| Reproduce an experiment | [Sumi Engineering Handbook](engineering/README.md) |

For a quick lookup from any of these paths, use the shared
[Sumi Technical Reference](reference/README.md).

## Find a subsystem

| Subject | Guides and evidence |
| --- | --- |
| [Applications](subsystems/applications/README.md) | [Install, replace or remove an app](users/applications/install-apps.md) · [Open files and start apps](users/applications/open-files.md) · [Control a running app](users/applications/control-apps.md) · [What apps may do](users/applications/app-permissions.md) · [Open files in your app](developers/applications/file-types.md) |
| [Desktop](subsystems/desktop/README.md) | [Run a session](desktop.md) · [Review the release checks](desktop-release.md) · [How one program reads the window of another](internals/desktop/reading-a-window.md) |
| [KuraFS](subsystems/kurafs/README.md) | [Operator guide](kura.md) · [Recover an item or a tree](kura.md#recover-an-item-or-a-tree) · [Storage invariants](invariants.md#16-kura-phase-10) |
| [Fude](subsystems/fude/README.md) | [Change how ls shows your files](users/fude/listing-files.md) |
| [Files](subsystems/files/README.md) | [How a folder is read while it changes](internals/files/reading-a-folder.md) · [How files are changed without losing one](internals/files/changing-files.md) |
| Graphics | [VirtIO GPU 2D](virtio-gpu.md) · [Measurements](graphics-stage1.md) · [Integration checks](graphics-validation.md) |
| ARM | [Run Sumi on ARM](arm64.md) · [Platform invariants](arm64.md#platform-invariants) |
| [Kokoro, the assistant](subsystems/assistant/README.md) | [Ask a language model](users/assistant/asking-a-model.md) · [Set up the models](administration/assistant/setting-up-models.md) · [Ask from a program](developers/assistant/using-sumi-ai.md) · [Model invariants](invariants.md#19-models-assistant-round-1) |
| [Frameworks](subsystems/frameworks/README.md) | [Overview and Kami example](developers/frameworks/README.md) · [Creating a framework](developers/frameworks/creating-frameworks.md) · [Conventions](developers/frameworks/conventions.md) |
| [Kami, the UI framework](subsystems/kami/README.md) | [Describe your window](developers/kami/describing-your-window.md) · [What a click or a key is for](developers/kami/clicks-and-keys.md) · [Let people select and copy text](developers/kami/text-and-fields.md) · [Show rows in a table](developers/kami/table.md) · [Scroll, and show thousands of elements](developers/kami/long-windows.md) · [Do slow work without stopping your window](developers/kami/background-work.md) · [Limits of a description](reference/kami/description-limits.md) |
| [Networking](subsystems/networking/README.md) | [Use the network](users/networking/network-tools.md) · [Use the network with std::net](developers/networking/std-net.md) · [Network settings](administration/networking/network-settings.md) · [How names are resolved](administration/networking/name-resolution.md) · [Whom programs trust for https](administration/networking/trusted-authorities.md) · [Network invariants](invariants.md#18-network-phase-11) |

The first framework is `sumi-ai`, for Sumi's own programs. The framework guides distinguish
it and today's Kami examples from the proposed Asobi pilot.

## Trace a decision or write a page

Check the [invariants](invariants.md) for standing rules. Look up design decisions
in [specifications](superpowers/specs/) and acceptance criteria in
[plans](superpowers/plans/). Scheduled work may still be pending.

To add a topic or subsystem landing page, start with the
[authoring rules](AGENTS.md) and [templates](templates/README.md).
