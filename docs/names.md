# Sumi names

Sumi (墨) is the ink of Japanese ink painting, sumi-e. The style draws on it: shades of grey from one diluted ink, with a single red seal (desktop design §2).

## The rule [decided, 2026-12-07]

- **System services are named for what they do**: short, lowercase, ending in `d` when they run in the background (`dispd`, `privd`). A message such as "dispd crashed; restarting" must say what broke.
- **Programs you run are plain words** (`bootlog`, `devctl`).
- **Drivers keep their hardware names** (`i8042`, `virtio-blk`); demo and test programs keep descriptive names (`devdemo`, `selftest`).
- **An ink-painting name is kept only where it is a product's identity** that people type or talk about. Even then, menus and windows say what the thing is (Suzuri's menu entry is "Terminal").

Why: the owner found ink names for services "vague and arbitrary" ("Gaku has crashed", "Shuin is requesting permission for X") and asked to name them for what they are (phase 7 design talk, `superpowers/specs/2026-12-07-sumi-consoles-design.md` §4).

## Products with ink names

| Product | Name | Meaning | Shown in menus as |
|---|---|---|---|
| Shell | **Fude** (筆), command `fude` | brush | Fude |
| File system | **Kura Filesystem**, KuraFS (蔵): crate `sumi-kurafs`, service `kurafsd`, tool `kura` (owner, 2026-12-11) | storehouse | (not in menus) |
| Terminal app | **Suzuri** (硯) | inkstone | Terminal |

## Graphical platform · 16 December 2026

**Kami** names the graphical environment and windowing system.
**Kami UI** is the declarative Rust framework, imported through
`kami::prelude::*`. **Sumi** owns the platform APIs in `sumi` and the
`cargo sumi` tooling. **Sumi Edit** is the text and project editor.
See the [9.11 design](superpowers/specs/2026-12-16-sumi-phase9-11-desktop-design.md)
for the planned public crates and the boundary with existing libraries.

Phase 9 uses the descriptive name `windowd` for the window server.
The application format is **Sumi App Bundle** (SAB). Its directory
ends in `.app`, as in `Suzuri.app`. See [the desktop guide](desktop.md).

The original product names were approved on 2026-12-06 and revised on 2026-12-07. Tana (file explorer) and Hanko (keyring and identity) were dropped: the file explorer is **Files**, the keyring will be **`keyringd`**.

## System services and commands

| What | Name | Since |
|---|---|---|
| Init (first process, root supervisor) | `init` (was `mizu`) | phase 6, renamed in phase 7 |
| Supervisor | `supervisor` (was `bunchin`); each instance logs under its node's name, e.g. `apps` | phase 6, renamed in phase 7 |
| Namespace service | `nsd` (was `ma`) | phase 6, renamed in phase 7 |
| Device manager | `devd` (was `fudebako`) | phase 6, renamed in phase 7 |
| Clock service (sets the kernel's clock once at start, then ends) | `clockd` | phase 12 |
| Display manager | `dispd` | phase 7 |
| Window server and compositor | `windowd` | phase 9 |
| Application broker for a desktop session | `appd` | phase 9 |
| Console (one per screen; also the F12 log screen) | `consoled` | phase 7 |
| Accounts service | `accountd` | phase 7 |
| Session service (login) | `logind` | phase 7 |
| Privilege service | `privd` | phase 7 |
| RAM file service (`/tmp`, home folders) | `ramfsd` | phase 7 |
| System image file service (`/sys`, `/bin`) | `sysfsd` | phase 7.7 |
| Network service (smoltcp stack, sockets, DHCP; `/svc/net`) | `netd` | phase 11 |
| Name resolver (`/svc/dns`) | `dnsd` | phase 11 |
| Model service (language models; `/svc/llm`) | `llmd` | assistant round 1 |
| Network card driver (`/dev/net0`; a driver keeps its hardware name) | `virtio-net` | phase 11 |
| Keyring | `keyringd` | later |
| Kept boot log and panic report | `bootlog` (command) | phase 7 |
| Driver status and restart | `devctl` (command) | phase 7 |
| Open a file in the app for its type, or start an app | `open` (command) | [open and tell](superpowers/specs/2026-12-23-open-tell-design.md) |
| Control a running app | `tell` (command) | [open and tell](superpowers/specs/2026-12-23-open-tell-design.md) |
| What apps may do, and taking it back | `security` (command) | [open and tell](superpowers/specs/2026-12-23-open-tell-design.md) |
| Kokoro's command line tool: a question to a language model | `ask` (command) | assistant round 1 |
| Day-one tools (`ls`, `cat`, `grep`, `id`, `env`, `uptime`, …; 27 in all) | plain words, as on Unix | phase 7 (7e) |
| Text editor (ported, keeps its name) | `kibi`; a menu or listing says "Text editor" | phase 7.6 |
| Rescue model library: normal start or rescue, access, menu, typed confirmation | crate `sumi-rescue` (approved: owner ruling Q2, 2026-12-19) | phase 10 stage 6 (6J-2) |
| Recovery menu program (Shift at startup, automatic fallback); a menu or listing says "Recovery" | `rescue` (approved: owner ruling Q2, 2026-12-19) | phase 10 stage 6 (6J-6 placeholder; the menu in 6J-7) |
| Recovery console login piece: physical console access without `logind` | `rescued` (approved: owner ruling Q2, 2026-12-19) | phase 10 stage 6 (6J-6) |

The phase 6 renames were made early in phase 7 (consoles spec §4); older plans and specs keep the old names, because they record what was built then.

## Kokoro

**Kokoro** is the assistant. The owner chose the name. `ask` is its command line tool, and `llmd` the
service that reaches a language model. The [assistant's page](subsystems/assistant/README.md) says
what there is of it today.

## Iro

**Iro** (色, colour) names Sumi’s [GPU driver architecture](superpowers/plans/2026-12-16-sumi-graphics.md#iro).
The planned C library is `libiro`, the Rust bindings are `iro` and the wire
protocol is `sumi-proto::iro`. Hardware drivers keep their device names.
