# Sumi names

Sumi (墨) is the ink of Japanese ink painting, sumi-e. The style draws on it: shades of grey from one diluted ink, with a single red seal (desktop design §2). The major programs are named after the painter's tools.

| Program | Name | Meaning | Why it fits |
|---|---|---|---|
| Shell | **Fude** (筆) | brush | What you write commands with. The command is `fude`. |
| Terminal | **Suzuri** (硯) | inkstone | The surface where brush and ink meet. |
| Windowing system | **Kami** (紙) | paper | The surface everything is painted on. |
| File system | **Kura** (蔵) | storehouse | Where valuables are kept safe; fits an integrity-first file system. |
| File explorer | **Tana** (棚) | shelf | How you browse the storehouse. |
| Keyring and identity | **Hanko** (判子) | personal seal | A seal is a signature in Japan; it echoes the red seal in the logo. |

Owner-approved on 2026-12-06.

## Provisional names (phase 6) — PROVISIONAL, for the owner to settle

Chosen by the designer while the owner was away (phase 6 design, `superpowers/specs/2026-12-06-sumi-services-design.md` §12.6). The code uses them, so a different choice is a rename.

| Program | Name | Meaning | Why it fits |
|---|---|---|---|
| Init (first process, root supervisor) | **Mizu** (水) PROVISIONAL | water | The first thing poured onto the inkstone; nothing starts without it. |
| Supervisor | **Bunchin** (文鎮) PROVISIONAL | paperweight | Keeps the sheet steady while you work, as a supervisor keeps services running. |
| Namespace service | **Ma** (間) PROVISIONAL | the space between things in a composition | Each process's namespace is the space it is given to see. (If two letters are too short as a command, *Yohaku* (余白), the deliberate blank space, says the same.) |
| Device manager | **Fudebako** (筆箱) PROVISIONAL | brush box | Holds every tool in its own slot, as the device manager holds every driver and its device. |

**Proposed rule, also provisional:** drivers keep their hardware names (`i8042`, `virtio-blk`), because there will be many and the hardware name is what anyone searches for; demo and test programs keep descriptive names (`devdemo`, `selftest`).

## Naming new programs

- Every major program gets a name from the same world: the tools, materials and craft of ink painting and calligraphy.
- Names are short, easy to type and pronounce, and written in lowercase as commands (`fude`, `kura`).
- A program's name is settled with the owner in its design talk, before its spec is written.
