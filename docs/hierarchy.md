# Sumi's file hierarchy

The standard for where things live in Sumi, like Linux's `hier(7)` and FHS. Started 2026-12-12 at the
owner's request ("we need to begin standardising those rules"), during the Kura design talk.

**Rules**
1. A new path is added here first. Specs and code refer to this file for where things go.
2. Names say what they hold (`/applications`, not `/apps`; `/var/state`, not `/var/lib`).
3. A name kept only for ported Unix software is a **view** onto the real place (as `/bin` is onto
   `/sys/bin`), marked *compatibility* below, never the standard.
4. Namespaces are per process (OS design §5.3): a path below says where it appears in a session's
   view; some appear only in particular views, which the table says.

The tables distinguish owner decisions from proposals. In the older
[Kura design](superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md),
“Phase 10” means KuraFS. Stage 3 moved `/home`, `/etc` and `/var` to
`kurafsd`. Stage 4 added `/usr`, `/applications`, `/sys` and `/bin`
and removed the RAM fallback. Only `kurafsd` receives the raw system disk.
Without a pool, the log stays visible and login services stay stopped.
The development runner keeps the persistent disk in this checkout's
`run/disk.img` and synchronizes the sealed system before boot.

## The system and software

| Path | What | Who writes | Held by | Source |
|---|---|---|---|---|
| `/boot` | the boot module's files: the programs that start the system (the early set: `init`, `nsd`, `supervisor`, `devd` and its drivers, `clockd`, `dispd`, `consoled`, `kurafsd`), the first stage of the service configuration (`/boot/etc/services.conf`), and on graphical boots the deferred `windowd` and `appd` binaries and desktop clients. The rescue system is planned for Stage 6 | nobody (read-only) | the boot module | phase 6; rescue: phase 10 §8.3 [decided]; the early set since stage 4, Task 9 (R94) |
| `/boot/applications/Suzuri.app` | immutable system terminal in the graphical broker's private view, reserved for bootstrap alongside installed applications | read-only | boot module | phase 9.9 |
| `/boot/applications/Kokoro.app` | the assistant, sealed as the terminal is. Of the copies of Kokoro, only this one may read windows and has `/svc/llm`. On graphical boots alone | read-only | boot module | assistant round 2, Task 25 |
| `/sys` | the system: sealed, versioned | only the update service | `kurafsd` (Kura volume `sys`, sealed) | 7.7 (image), phase 10 §9 [decided]; served from Kura since stage 4, Task 7 |
| `/sys/bin`, `/sys/lib`, `/sys/include` | the system's programs, libraries, C headers | (as `/sys`) | (as `/sys`) | 7.7 [decided] |
| `/sys/services` | the service programs of the second stage (`accountd`, `netd`, `dnsd`, `llmd`, `ramfsd`, `logind`, `privd`; `netd` and `dnsd` since phase 11, `llmd` since assistant round 1), `0755`; not on `PATH` (a service is not a command) | (as `/sys`) | (as `/sys`) | phase 10 stage 4, Task 9 (R94) |
| `/sys/etc/services.conf` | the second stage of the service configuration: the services `init` starts once `kurafsd` serves `/sys` (programs below `/boot` or `/sys`), checked with the first stage, `/boot/etc/services.conf`, as one | (as `/sys`; xtask today) | (as `/sys`) | phase 10 §8.3; stage 4, Task 8 (R93) |
| `/sys/share/doom` | locally configured game data for `/bin/doom` | (as `/sys`) | (as `/sys`) | T6 |
| `/sys/share/certs/trusted.pem` | the authorities Mozilla trusts for websites (`0644`): whole certificates, each with its name and SHA-256, and the one name limit Mozilla sets; beside it `LICENSE`, the list's licence | (as `/sys`; from [third_party/mozilla-certs](../third_party/mozilla-certs/SUMI.md)) | (as `/sys`) | [phase 12 §5.1](superpowers/specs/2026-12-22-sumi-phase12-https-design.md) |
| `/sys/share/awk/LICENSE` | the notice of Lucent Technologies, whose licence for `/bin/awk` asks that it goes with every copy (`0644`) | (as `/sys`; from [third_party/awk](../third_party/awk/SUMI.md)) | (as `/sys`) | T13 |
| `/sys/share/types.toml` | the system's file types (`0644`): the name, extensions and parent of each, in the format of `[types]` in `app.toml`. An app cannot redefine one or claim its extensions | (as `/sys`; from [user-std/appd/data/types.toml](../user-std/appd/data/types.toml)) | (as `/sys`) | [open and tell §4](superpowers/specs/2026-12-23-open-tell-design.md) |
| `/sys/fonts`, `/sys/themes`, `/sys/files/actions` | fonts, themes, Files' system-wide actions | (as `/sys`) | (as `/sys`) | desktop design §5, §8.13, §9.9 |
| `/bin` | a view of `/sys/bin` | (as `/sys`) | `kurafsd` (the volume `sys`'s directory `bin`: one file under both names) | 7.7 [decided]; served from Kura since stage 4, Task 7 |
| `/usr` | shared files added after install, as on Unix (`0755`, root's) | root, through `sudo` | `kurafsd` (Kura volume `usr`), in every session's view | phase 10 [decided]; served since stage 4, Task 5 |
| `/usr/local/bin`, `/usr/local/lib`, `/usr/bin`, `/usr/lib` | programs and libraries added by admins (`0755`, root's; made by xtask in a new pool, and by every `/sys` sync, when missing) | (as `/usr`) | (as `/usr`) | phase 10 [decided]; stage 4, Task 5 |
| `/applications` | system-wide Sumi App Bundles in `/applications/NAME.app/` with its `app.toml` | admins, through `sudo` | `kurafsd` (Kura volume `applications`), in every session's view | phase 10, desktop design §9.10 [decided]; served since stage 4, Task 5 |

**Search order (Kura Stage 4, R98).** Console sessions, Suzuri shells and the
environment rebuilt by `privd` use `PATH=/bin:/usr/local/bin:/usr/bin`.
The dynamic linker's default search order is `/sys/lib`, `/usr/local/lib`,
then `/usr/lib`. Installed programs and libraries need execute permission.
`sudo` resolves bare command names directly under `/bin`. Explicit paths
must be under `/bin/`, `/sys/bin/` or `/boot/`. A marked program can only
load library code through the trusted system connection (A8).

## Settings and state

| Path | What | Who writes | Held by | Source |
|---|---|---|---|---|
| `/etc` | settings people may read and change; public copies `/etc/passwd`, `/etc/group` (no hashes) | root, through `sudo`; `accountd` for its copies | `kurafsd` (Kura volume `etc`) | phase 10 §10.2 [decided] |
| `/etc/passwd`, `/etc/group` | the public copies of `accountd`'s record (`0644`), written at its every start and after each change; seeded on a new disk | `accountd` | `kurafsd` (Kura volume `etc`) | phase 10 stage 3, decisions C4, C6 [decided] |
| `/etc/console.conf` | the console settings (`0644`), seeded on a new disk from the image's `console.conf` | root, through `sudo` | `kurafsd` (Kura volume `etc`) | phase 10 stage 3, decision C6 [decided] |
| `/etc/models.toml` | the language models that `llmd` may connect to (`0644`). Not there on most disks: there are no models then. A new run disk (`kura-image --run`) has one entry, for a server on the computer that runs QEMU | root, through `sudo` | `kurafsd` (Kura volume `etc`); `llmd` reads it at each question if it has changed | assistant round 1, [design §4.1](superpowers/specs/2026-12-23-assistant-design.md); [the rules](reference/assistant/models-file.md) |
| `/etc/certs` | whom programs trust for TLS (`https`), beside the system's list `/sys/share/certs/trusted.pem`. This folder and the two in it are root's, `0755`; `kurafsd` makes those that are missing at each start that can write. If one is missing or cannot be read, programs refuse every secure connection | root, through `sudo` | `kurafsd` (Kura volume `etc`), in every view that has `/etc`, and under Fude's `only net` | [phase 12 §5.1](superpowers/specs/2026-12-22-sumi-phase12-https-design.md); [NET12](invariants.md#18-network-phase-11) |
| `/etc/certs/trusted` | authorities the admin adds, in files whose names end in `.pem`; others are ignored | (as `/etc/certs`) | (as `/etc/certs`) | phase 12 §5.1; [how to](administration/networking/trusted-authorities.md) |
| `/etc/certs/blocked` | authorities the admin blocks, by their key; it wins over every other list. Anything whose name does not end in `.pem` stops all secure connections | (as `/etc/certs`) | (as `/etc/certs`) | phase 12 §5.1; [NET13](invariants.md#18-network-phase-11) |
| `/var/log` | logs, once a log service exists (created empty in phase 10) | the log service | `kurafsd` (Kura volume `var`) | phase 10 §21.10 [proposal] |
| `/var/state/NAME` | a service's ordinary state, readable by admins like any file | that service | `kurafsd` (Kura volume `var`) | 2026-12-12 [proposal] |
| `/var/private/NAME` | a service's **own storage** (`storage = own`): present only in that service's own view; empty in every other view, root's included | that service alone | `kurafsd` (Kura volume `service/NAME`), added to that view by `init` (Derive's `add`, Task 11) | phase 10 §10.1 [decided 2026-12-12; built in stage 3] |
| `/var/private/appd` | desktop policy, registry and restore data in the authenticated broker view only | the session broker | private Kura service volume with one leaf per UID | phase 9.9 on the [authenticated image](desktop.md) |
| `/var/private/accountd` | `accountd`'s record: `passwd`, `group`, `hashes`, `retired` (`0600`); a change goes through `NAME.new` and the empty marker `new.ready`; seeded on a new disk | `accountd` alone | `kurafsd` (Kura volume `service/accountd`) | phase 10 stage 3, decisions C4–C6 [decided] |
| `/var/lib` | *compatibility*: a view of `/var/state` for ported software | (as `/var/state`) | | phase 13 or later [proposal] |

## People's files and scratch

| Path | What | Who writes | Held by | Source |
|---|---|---|---|---|
| `/home` | the homes, one per person (root's, `0755`) | (its entries are volumes) | `kurafsd` | 7d, phase 10 [decided] |
| `/home/NAME` | a person's files (`0700`) | that person (F1) | `kurafsd` (Kura volume `home/NAME`) | phase 10 [decided] |
| `~/applications` | per-user Sumi App Bundles in `~/applications/NAME.app/`; in every new home, and added to an older one when a desktop session starts | that person | (their home) | phase 10 [decided] |
| `~/.config` | a person's settings (`~/.config/fude/init`, `~/.config/sumi/…`) | that person | (their home) | 7e, desktop design |
| `/tmp` | scratch, in RAM, lost at every start (`1777`) | anyone (sticky) | `ramfsd` | 7d [decided] |

## Devices, services and administration (not files)

| Path | What | In which views | Source |
|---|---|---|---|
| `/dev` | devices (`/dev/blk0`, `/dev/kbd0`, `/dev/rtc0`, …) | each view keeps the devices it uses by name; none keeps `/dev` whole but the services boot's tests (`raw_disk = yes`, `raw_net = yes`); among them `netraw`, the network card driver's guest check | phase 6, phase 10 stage 4 (R85), phase 11 (NET1) |
| `/dev/blk0` | the raw disk (the Kura pool's) | held by `kurafsd`'s view alone (`sumi-config` refuses any other keep of it, below it, of `/dev` or `/`) | phase 10 stage 4, Task 1 (R81, R85) [decided] |
| `/dev/blk1` | the export disk (KuraFS 6K-1; owner ruling Q8: one export disk, blk1, in rescue only) | held by the rescue stage's `kurafsd` alone, as an optional keep (`sumi-config` refuses any other keep of it, below it, of `/dev` or `/`; the normal `kurafsd` never keeps it), or, as for `/dev/blk0`, by a `raw_disk = yes` node in an image without `kurafsd`; since 6K-1b the rescue start probes it without `WRITE`, and only an admitted export session opens it to write | KuraFS 6K-1a, 6K-1b (K10, K-R3, K-E3) |
| `/dev/rtc0` | the hardware clock (`rtc`), read once at start to set the kernel's clock | kept by `clockd`'s view alone, and by the services boot's tests, which keep `/dev` whole. A `sumi-config` test holds this for every configuration in the repository; the parser does not refuse the path. Every other program reads the date from the kernel, so it needs no path for it | phase 12 part A ([X11](invariants.md#9-hardware)) [decided] |
| `/dev/net0` | the network device (`virtio-net`'s frames) | held by `netd`'s view alone (`sumi-config` refuses any other keep of it, below it, of `/dev` or `/`); `raw_net = yes` in test configurations without `netd` | phase 11 milestone 1 (NET1) [decided] |
| `/svc` | services anyone may reach (`/svc/accounts`, `/svc/privilege`, …) | sessions | phase 6 |
| `/svc/net` | the network service (`netd`): interfaces and status; sockets from milestone 2 Task 7 | anyone whose view keeps it (console sessions; programs `privd` starts as root; `logind` and `privd`, which keep `/svc` whole; `dnsd`; `appd` and the desktop terminal it starts, with what its shell runs; no other application `appd` launches) | phase 11 milestone 2, Task 6; the desktop terminal: ruling R8, milestone 4 |
| `/svc/dns` | the name service (`dnsd`): `Resolve` a name to IPv4 addresses | anyone whose view keeps it (console sessions; programs `privd` starts as root; `logind` and `privd`, which keep `/svc` whole; `appd` and the desktop terminal it starts, with what its shell runs; no other application `appd` launches) | phase 11 milestone 3, Task 4; the desktop terminal: ruling R8, milestone 4 |
| `/svc/llm` | the model service (`llmd`): which language models there are, and a question to one with its answer in pieces | anyone whose view keeps it, as for `/svc/dns`, but no service that `init` starts except `logind` and `privd`, which keep `/svc` whole. A session starts without it when it is not there | assistant round 1, [design §4.1](superpowers/specs/2026-12-23-assistant-design.md) |
| `/admin` | administration nodes (`/admin/homes`, served by `kurafsd` since stage 3; `/admin/kurafs`, …) | only the views configured for each | 7d, phase 10 |
| `/admin/power` | Schedule or cancel a power-off or restart with `init` | `privd` and programs it starts as root | [Shutdown §5](superpowers/specs/2026-12-14-sumi-shutdown-design.md) |
| `/admin/display/notice` | Deliver shutdown notices to `dispd` | Only `init` retains the mount | Shutdown §6.3 |
| `/admin/net` | `netd`'s administration node: listen and configure grants, configuration, every app's sockets (Task 8) | `privd`'s alone (a `sumi-config` rule from Task 9) | phase 11 milestone 2, Task 6 |
| `/admin/kurafs-storage` | `kurafsd`'s storage node: opens a service's own volume (`OpenStorage`) | `init`'s alone (`sumi-config` refuses any view that keeps it, `/admin` or `/`) | phase 10 stage 3, Task 11 [decided] |

## Disks and rescue

| Path | What | In which views | Source |
|---|---|---|---|
| `/disks/NAME` | other Kura pools (a second disk) | sessions | phase 10b [decided] |
| `/pool` | the whole pool, read-only, every volume at its usual path below it (`/pool/home/jeff`, `/pool/var/private/accountd`) | the rescue system only | phase 10 §8.3, §10.1 [decided] |
