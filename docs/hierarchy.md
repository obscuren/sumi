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

Markers: [decided] the owner's decision; [proposal] the designer's, open to correction. "Phase 10"
means the Kura Filesystem (spec `superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md`); until
it is built, `/sys` is the system image (`sysfsd`) and the paths that need Kura do not exist yet;
`/home`, `/etc` and `/var` are `kurafsd`'s since phase 10 stage 3 (in RAM on a disk without a
Kura pool).

## The system and software

| Path | What | Who writes | Held by | Source |
|---|---|---|---|---|
| `/boot` | the boot module's files: the programs that start the system and the rescue system | nobody (read-only) | the boot module | phase 6; rescue: phase 10 §8.3 [decided] |
| `/boot/applications/Suzuri.app` | immutable system terminal on the graphical acceptance image | read-only | boot module | phase 9.9 |
| `/sys` | the system: sealed, versioned | only the update service | Kura volume `sys` | 7.7 (image), phase 10 §9 [decided] |
| `/sys/bin`, `/sys/lib`, `/sys/include` | the system's programs, libraries, C headers | (as `/sys`) | (as `/sys`) | 7.7 [decided] |
| `/sys/fonts`, `/sys/themes`, `/sys/files/actions` | fonts, themes, Files' system-wide actions | (as `/sys`) | (as `/sys`) | desktop design §5, §8.13, §9.9 |
| `/bin` | a view of `/sys/bin` | (as `/sys`) | `kurafsd` (today `sysfsd`) | 7.7 [decided] |
| `/usr` | shared files added after install, as on Unix | root, through `sudo` | Kura volume `usr` | phase 10 [decided] |
| `/usr/local/bin`, `/usr/local/lib`, `/usr/bin`, `/usr/lib` | programs and libraries added by admins | (as `/usr`) | (as `/usr`) | phase 10 [decided] |
| `/applications` | system-wide Sumi App Bundles in `/applications/NAME.app/` with an `app.toml` manifest | admins, through `sudo` | Kura volume `applications` | Kura system migration and Phase 9 desktop integration [pending] |

**Search order** [phase 10 §9]: libraries `/sys/lib`, `/usr/local/lib`, `/usr/lib`; a program started
through `sudo` loads only from `/sys/lib` (A8) [decided]. `PATH`: `/bin`, `/usr/local/bin`, `/usr/bin`
[proposal].

## Settings and state

| Path | What | Who writes | Held by | Source |
|---|---|---|---|---|
| `/etc` | settings people may read and change; public copies `/etc/passwd`, `/etc/group` (no hashes) | root, through `sudo`; `accountd` for its copies | `kurafsd` (Kura volume `etc`) | phase 10 §10.2 [decided] |
| `/etc/passwd`, `/etc/group` | the public copies of `accountd`'s record (`0644`), written at its every start and after each change; seeded on a new disk | `accountd` | `kurafsd` (Kura volume `etc`) | phase 10 stage 3, decisions C4, C6 [decided] |
| `/etc/console.conf` | the console settings (`0644`), seeded on a new disk from the image's `console.conf` | root, through `sudo` | `kurafsd` (Kura volume `etc`) | phase 10 stage 3, decision C6 [decided] |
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
| `~/applications` | per-user Sumi App Bundles in `~/applications/NAME.app/` | that person | (their home) | phase 10 [decided] |
| `~/.config` | a person's settings (`~/.config/fude/init`, `~/.config/sumi/…`) | that person | (their home) | 7e, desktop design |
| `/tmp` | scratch, in RAM, lost at every start (`1777`) | anyone (sticky) | `ramfsd` | 7d [decided] |

## Devices, services and administration (not files)

| Path | What | In which views | Source |
|---|---|---|---|
| `/dev` | devices (`/dev/blk0`, `/dev/kbd0`, `/dev/rtc0`, …) | sessions keep the ones configured | phase 6 |
| `/svc` | services anyone may reach (`/svc/accounts`, `/svc/privilege`, …) | sessions | phase 6 |
| `/admin` | administration nodes (`/admin/homes`, served by `kurafsd` since stage 3; `/admin/kurafs`, …) | only the views configured for each | 7d, phase 10 |
| `/admin/kurafs-storage` | `kurafsd`'s storage node: opens a service's own volume (`OpenStorage`) | `init`'s alone (`sumi-config` refuses any view that keeps it, `/admin` or `/`) | phase 10 stage 3, Task 11 [decided] |

## Disks and rescue

| Path | What | In which views | Source |
|---|---|---|---|
| `/disks/NAME` | other Kura pools (a second disk) | sessions | phase 10b [decided] |
| `/pool` | the whole pool, read-only, every volume at its usual path below it (`/pool/home/jeff`, `/pool/var/private/accountd`) | the rescue system only | phase 10 §8.3, §10.1 [decided] |
