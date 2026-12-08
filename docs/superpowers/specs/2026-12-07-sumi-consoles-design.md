# Sumi phase 7: consoles, terminal, login and the first shell — design

Status: approved by the owner, 2026-12-07, after the phase 7 design talk and a builder check.
Builds on, and wins over where they differ for phase 7 and 7.5:
- OS design `2026-12-06-os-design.md` §5.4–5.6, §5.9, §7 (phase 7 and 7.5).
- Style, consoles and desktop design `2026-12-06-desktop-design.md` §5, §6, §7, §8.1, §8.8, §8.12, mockups 02, 04, 05, 13.
- Security and IPC design `2026-12-06-security-ipc-design.md` §2, §3.6.
- Services design `2026-12-06-sumi-services-design.md` (supervisors, namespaces, drivers as built in phase 6).
- Hardening design `2026-12-07-sumi-hardening-design.md` (64-bit handles, deferred work and limits, reservations and apps, driver restart as a capability).
- Fude shell design `2026-12-06-fude-shell-design.md` and host notes `../plans/fude-host-notes.md`.
- Names `../../names.md` (rewritten by this design, §4).

Mockups shown in the talk (kept in the brainstorm folder, not in git): the panic screen (§8) and the borrowed screen (§9). The console mockups 04 and 05 are in `2026-12-06-desktop-mockups/`.

Tags: **[decided]** the owner decided it (in this talk unless a source is given); **[proposal]** the designer's call, not objected to; **[builder]** left to whoever builds it.

---

## 1. Intent and why

Phase 7 makes Sumi usable at a text console: the owner logs in on Ctrl+Alt+F1–F5, gets Fude (the shell built on brush), and pipes commands through a first set of tools, in Sumi's own style. Phase 7.5 follows straight after: the original Doom, borrowing a console's whole screen, through a minimal C library.

What the owner wants from it:
- **Daily terminal work feels right.** The consoles are real terminals (xterm-compatible, true colour, alternate screen, mouse reporting), because Claude Code, editors and the shell will live there. [decided, os-design §5.6]
- **Robust by construction.** One console crashing never takes the others down; a program that dies while holding the whole screen can never leave a dead console behind; a kernel panic always shows a calm, honest report. [decided]
- **No powers hidden behind root.** System actions are narrow capabilities handed out per action by one privilege service; nothing checks "uid 0". [decided, owner ruling 2026-12-07]
- **Names that say what things are.** System services are named for what they do (`dispd`, `privd`), so a message like "dispd crashed" is clear. [decided, §4]
- **Solid kernel choices, compared with other kernels.** Every kernel-level choice below was made after comparing Linux, Zircon/Fuchsia, seL4, Genode, macOS and Redox. [decided: the owner asked for this]

## 2. Goals, non-goals, anti-goals

### Goals
1. Five consoles on Ctrl+Alt+F1–F5 (and Super+F1–F5), each its own process, each a full terminal, with the status row of desktop §7.2. [decided]
2. An F12 log screen showing the system log, before and after login. [decided]
3. Multi-user login on any console; `sudo` and admin actions through one privilege service with narrow grants. [decided]
4. Fude running on Sumi with pipes, redirections, job control (Ctrl+C, Ctrl+Z, `fg`, `bg`, `jobs`) and narrowing (`only`) for folders. [decided]
5. A partial Rust `std` for Sumi, so the consoles, Fude and the tools are ordinary Rust programs. [decided, 2026-12-06]
6. A program can borrow its console's whole screen and give it back intact. [decided: firm requirement]
7. A kernel panic screen. [decided]
8. Phase 7.5: Doom through musl and a Sumi system-call layer. [decided]

### Non-goals (phase 7)
- Persistence. Home folders, `/tmp`, account changes and settings live in RAM until Kura (phase 10). [decided: "having no persistence is absolutely fine for a half finished system"]
- The desktop on F6 (phase 8). Networking (phase 11). The full `std` (phase 12) and POSIX layer (phase 13).
- Mouse selection and copy/paste in consoles (phase 9's clipboard service). Fallback fonts for CJK and emoji (phase 9, desktop §12).
- A user-space log service (later, §7.6).
- GNU-exact tools (uutils later, §14).

### Anti-goals (failure even if it works)
- A console, or the terminal emulator inside it, holding the power to become another user.
- A dead console after a full-screen program crashes (the Linux `kbd_mode -a; reset` problem).
- Any system action gated on uid 0, or password hashes readable by root.
- A fake login prompt that a user cannot tell from the real one.
- GPL code (Doom) committed to Sumi's repository.
- Vague names in messages.

## 3. Constraints

- Everything from phases 1–6 and the hardening round still holds: MIT; x86_64 only; Limine; QEMU TCG on an Apple Silicon Mac (slow, so tests are bounded); no ambient authority; rights only shrink; out of memory is an error, never a panic on a user-reachable path; everything is charged to a job; SIP; 64-bit handle values; hard limits; reservations beside caps; apps. [decided]
- **Toolchains** [decided, §15]: the kernel, `sumi-rt` and the existing `no_std` services stay on Rust 1.98 stable and `x86_64-unknown-none`. Programs on `std` use a pinned nightly with `-Zbuild-std` and the `x86_64-unknown-sumi` target.
- Borrowed code must be MIT-compatible: Apache-2.0 (`alacritty_terminal`), MIT (brush, musl) are fine. GPL code is never copied into the repository; Doom is fetched at build time (§18.5). [decided]
- No new host tools: the Mac's clang emits x86_64 ELF objects and the Rust toolchain ships `rust-lld` (checked 2026-12-07). [proposal]
- Tests that run QEMU must be bounded in time. The copy-cost measurement (§6.4) runs as the plan's first task after the hardening round merges. [decided: "we will need to test"; go given 2026-12-07]

## 4. Names [decided]

**Rule.** System services are named for what they do, short, ending in `d` when they run in the background. Programs you run are plain words. Drivers keep their hardware names. An ink-painting name is kept only where it is a product's identity that people type or talk about; even then menus and windows say what the thing is. [decided: the owner rejected ink names for services as "vague and arbitrary", e.g. "Gaku has crashed"]

| What | Name | Status |
|---|---|---|
| Shell | **Fude** (`fude`) | kept [decided] |
| Windowing system | **Kami** | kept [decided] |
| File system | **Kura** | kept [decided] |
| Terminal app (phase 9) | **Suzuri**; its menu entry and window say **Terminal** | kept [decided] |
| File explorer | **Files** (Tana dropped) | [decided] |
| Keyring (later) | **`keyringd`** (Hanko dropped) | [decided] |
| Display manager | **`dispd`** | new [decided] |
| Console (one per screen; also the F12 log screen) | **`consoled`** | new [decided] |
| Accounts service | **`accountd`** | new [decided] |
| Session service (login) | **`logind`** | new [decided] |
| Privilege service | **`privd`** | new [decided] |
| RAM file service | **`ramfsd`** | new [decided] |
| Init (was `mizu`) | **`init`** | rename [decided] |
| Supervisor (was `bunchin`) | **`supervisor`**; instances still log under their node's name (`apps`) | rename [decided] |
| Namespace service (was `ma`) | **`nsd`** | rename [decided] |
| Device manager (was `fudebako`) | **`devd`** | rename [decided] |
| Kept boot log and panic report | **`bootlog`** (command) | [proposal] |
| Driver status and restart | **`devctl`** (command) | [proposal] |

`docs/names.md` is rewritten to this table and rule when this design is committed. The renames of phase 6 programs are a mechanical task early in phase 7 [builder: one commit, after the hardening round merges].

## 5. Approaches considered (per question)

Each row is a decision taken in the talk; the comparison with other systems is in the section named.

| Question | Picked | Rejected, and why | § |
|---|---|---|---|
| Consoles: processes | One process per console (Genode) | One process for all (Fuchsia virtcon, Redox fbcond): one crash takes all five | 6 |
| Getting pixels to the screen | Copy changed rectangles first; measure; direct mapping only for full-resolution borrowers if numbers demand | Direct mapping now: revoking a mapping from another process on switch | 6 |
| System log | Kernel ring with levels and tags now; user-space log service later on top | Log service now: nothing in phase 7 needs its extras | 7 |
| Panic screen | A clean report page (drm_panic-like) | Appending to the screen (classic Linux) | 8 |
| Panic behaviour | Halt, wait for a key, then restart; `reboot:N` option | Restart at once (macOS, Windows, Fuchsia): no time to read | 8 |
| Borrowed low-res pixels | Whole-number square pixels, filling (A); 4:3 tall pixels as an option (B) | — | 9 |
| Terminal emulator | `alacritty_terminal`, vendored and trimmed by 40%, behind `sumi-term` | Own model on `vte` (≈6,000 lines of edge cases to write); `termwiz` (heavier) | 10 |
| Working directory | A path string inside the process's namespace (Fuchsia) | A directory handle (WASI style): grants nothing extra, but `getcwd` wants a path | 11 |
| Pipes | A kernel stream object (Zircon socket) | Byte streams over channels (message queue fills, no partial writes); user-space shared-memory rings (Genode, seL4: tricky code in every program) | 11 |
| Ctrl+C | Console tells the shell; the shell interrupts or kills the job (Fuchsia pty events, Plan 9 notes) | Console interrupting the job itself (Linux): needs process structure only the shell has | 12 |
| Ctrl+Z | Kernel job suspend with suspend tokens (Zircon) | Unix stop signals: Sumi has no signals | 12 |
| Day-one tools | A small Sumi tool set now; uutils later (C) | uutils now (unknown porting cost); own tools forever | 14 |
| `std` | Pinned nightly for `std` programs only, overlaying Sumi's files on its library; upstream a tier 3 target later | Own Rust toolchain (Redox's old route: heavy for one person); a std-shaped crate (forks every dependency) | 15 |
| Accounts | `accountd` owns users, groups and hashes; hashes never leave it (macOS) | `/etc/shadow` readable by root (Linux, Redox) | 16 |
| First account | Built into the ramdisk from a host-side file; first-boot setup with Kura | First-boot setup now: would ask at every boot | 16 |
| Who may become another user | `logind` and `privd` only; never a console | `login` inside the console (Linux getty/login) | 16 |
| Apps and the shell | One app per login session; a capped job per pipeline; the shell has no `APP` | Shell with `APP` (reopens the hole the hardening round closed); shell with `APP` plus a per-user limit (a second counting scheme) | 17 |
| C library | musl over a Rust layer, `sumi-posix` (seL4's route) | relibc (younger, Node.js unproven); own libc in Rust (years of POSIX); picolibc/newlib (dead end for phase 13) | 18 |

---

## 6. Screens: the display manager `dispd`

### 6.1 What is already built and decided
- The kernel hands the framebuffer over once, stops drawing, and takes the screen back if the handle closes. It keeps its own mapping for life, so a panic always takes the screen (built: 751e9c5). [decided]
- Ctrl+Alt+F1–F6 and Super+F1–F6 switch screens; programs never see them (desktop §7.4). [decided]
- One reader per keyboard or mouse; a second open gets `BUSY` (phase 6 as built). [decided]

How others do it (from the talk): Linux keeps consoles in the kernel and hands the screen to X or Wayland by cooperative VT switching, with logind revoking input; Fuchsia's virtcon hosts every console and the log console in one program; Genode runs one process per terminal behind a GUI server that alone reads input; Redox's `inputd` alone reads input and switches consoles while `fbcond` draws them all; macOS has no consoles.

### 6.2 Design
1. **`dispd` owns the screen and input** [decided]. It is the only reader of `/dev/kbd0` and `/dev/mouse0`, holds the framebuffer object, owns the switch keys, F12 and the take-back key (§9.5), draws the status row (desktop §7.2) and the admin box (§16.5), and passes key and mouse events to the screen in front.
2. **One `consoled` process per console** [decided], supervised (restart on crash). Console 3 crashing leaves 1, 2, 4 and 5 untouched; console 3 restarts at its login prompt, and its shell sees its terminal close and ends (§12.6).
3. **The framebuffer object** [proposal]. At boot the kernel makes a framebuffer object (the framebuffer's pages plus width, height, stride and pixel format) and puts it in `init`'s bootstrap, as it does the hardware authority. `init` passes it to `dispd` by config grant. Mapping it the first time is the handover: the kernel stops drawing log lines (they still go to serial and the log ring, §7). When its last handle closes, the kernel draws the log again from that moment, starting with a line saying the display manager ended. [builder: an explicit claim call vs. claim on first map]
4. **If `dispd` crashes** [proposal]: the kernel takes the screen back (point 3), the supervisor restarts `dispd`, it claims the framebuffer again, and each `consoled` reconnects (open-and-retry on `dispd`'s service) and sends its whole screen. Consoles keep their own pixel buffers, so nothing on them is lost.
5. **Keys** [proposal]. `dispd` reads raw key events (HID usages) and keeps modifier state. It acts on its own keys and forwards the rest to the front screen as Sumi key events (usage, press/release/repeat, modifiers). Turning keys into characters (the keyboard layout) happens in `sumi-term` (§10), so the desktop's terminal does the same. The layout comes from the settings file built into the image (desktop §8.1); US by default. [builder: layout table format]
6. **F6 before phase 8** [proposal]: the status row shows `6 —` (desktop §7.2's "desktop disabled") and Ctrl+Alt+F6 / Super+F6 do nothing.
7. **Status row** [decided content, desktop §7.2; additions proposal]: `■ Sumi · sumi    1 [2] 3 4 5 │ 6 —   12 log            jeff · Sun 7 Dec 14:03`.
   - `12 log` is dim normally and drawn in the warning colour while there are unseen warnings or errors (§7.4).
   - While `logind` or `privd` holds this screen's input, the left part reads `■ login` or `■ admin` (§16.4: the mark a fake prompt cannot draw).
   - **Only `logind` and `privd` can set the mark and the user name**, never a console [proposal, the designer's call after the builder check]. `dispd` gives each `consoled` its screen connection plus a **screen ticket**, a handle that names that screen and that the console can only pass on. `consoled` passes the ticket to `logind` with its session terminal. `logind` and `privd` each hold their own connection to `dispd` (in no other view), on which `SetMark(ticket, login|admin|none)` and `SetUser(ticket, name)` are accepted. A console, which parses whatever programs print, therefore cannot fake the mark for itself or another screen.
   - **Date and time need a wall clock**, which Sumi does not have yet (the kernel clock is monotonic). [proposal] A small `rtc` driver under `devd` (CMOS ports 0x70/0x71) publishes `/dev/rtc0`; `dispd` reads it once and adds the monotonic clock. Time zone from the settings file, UTC by default. [builder]

### 6.3 Screens and their protocol [proposal; encoding builder]
- A **screen** is a connection from a `consoled` (or, in phase 8, Kami) to `dispd`: a screen number (1–5, 12), a pixel memory object the size of the screen area above the status row, in the framebuffer's pixel format, and messages: `Damage(rects)` from the screen; `Shown` (after `dispd` copied it), `Front`/`Back` (it is now in front or not), key and mouse events, and `UserChanged`/`Unseen(n)` towards `dispd` for the status row.
- `dispd` copies only when the screen is in front. A switch copies the new screen whole.

### 6.4 Copy first, measured [decided: measure before choosing]
- Copy changed rectangles first. A switch is a full copy; a terminal line is a few hundred KB. No process ever holds a mapping that must be taken away from it.
- A low-resolution borrowed screen costs nothing extra: `dispd` must scale every pixel anyway, and the scaling is the copy (§9).
- **The measurement is the first task of the phase 7 plan**, run once the hardening round has merged [decided: the owner gave the go on 2026-12-07]: full-frame and per-line copy cost at 1920×1200 under TCG, and 320×200 scaled ×6. Direct mapping of the framebuffer is then considered only for full-resolution borrowers, and only if the numbers call for it. [decided: measure; proposal: what is measured]
- **Targets under TCG** [proposal, the designer's call after the builder check]: a 320×200 frame scaled ×6 and copied in at most 20 ms (Doom's 35 frames a second with room to spare); a full-screen terminal scroll at most 30 ms; a screen switch at most 100 ms. If a target is missed, first make the copy faster (SSE copies, scaling by duplicating whole rows, copying only damaged rows); direct mapping, with revoking the mapping on a switch, is planned only if that still misses. The plan therefore needs no revoke task unless the measurement says so.

---

## 7. The system log and the F12 screen

### 7.1 Decided
- An F12 log screen, like Linux tty12; system logs only, because it is visible before login; every line tagged with where it came from; Shift+PgUp/PgDn; a level filter; `12 log` lit on unseen warnings. [decided, 2026-12-07]
- **The kernel ring is the system log for now; a log service comes later on top of it.** [decided]

How others do it: Linux has a kernel ring buffer with levels (`dmesg`) and journald on top; Fuchsia a kernel debuglog that Archivist drains; macOS a user-space `logd`; Genode a log server; Redox a user-space `logd`.

### 7.2 The kernel log ring [proposal; sizes builder]
- The kernel keeps a fixed ring (about 256 KiB) of records: sequence number, time since boot, level (`debug`, `info`, `warn`, `error`, plus the `ok` status of kernel setup lines), process name (the tag), pid, app id, and the text (one line).
- It overwrites the oldest records and counts what it dropped; a reader that falls behind sees a gap in sequence numbers and shows "N lines dropped".
- Logging gains a level: `debug_write` keeps its meaning (info), and a new call (or an extension) takes the level [builder]. Tags cannot be forged: the kernel fills in the writer's name, pid and app id.
- **Readers:** a log-reader object, made by the kernel at boot and handed to `init` like the framebuffer object, reads records from a sequence number onwards and signals readable when newer records arrive. Only the F12 screen and `bootlog` get it by config.
- **Writers:** only system services and drivers get a debug-log handle (by config, as now). Programs in a login session never do; their output goes to their terminal. So nothing a user runs appears on F12.
- The panic screen reads the last 20 records from the same ring without taking locks (§8.3).

### 7.3 The F12 screen [proposal]
- `consoled` started in **log mode**: read-only, no login, no shell. It reads the ring from the beginning (so the boot log is there) and draws it in the boot log's table format (desktop §6.3): time, tag, message, status word.
- Shift+PgUp/PgDn scroll. A level filter key cycles all → warnings and errors → errors only [builder: keys]. End returns to the live tail.
- It is screen 12 for `dispd`; Ctrl+Alt+F12 and Super+F12 show it.

### 7.4 Unseen warnings [proposal]
The log screen counts `warn` and `error` records that arrived since it was last in front and sends `Unseen(n)` to `dispd`; `dispd` draws `12 log` in the warning colour while n > 0. Showing F12 resets it.

### 7.5 `bootlog`
A command that prints the ring (the boot log and everything since) to its terminal; `bootlog --panic` prints the report kept from a panic in the previous boot (§8.4). It holds a log-reader handle, so it is a system command started with that handle [builder: how a user command gets it; simplest: `bootlog` is a tiny service-backed command, or the ring is readable by all users through `/svc/log` filtered to system tags].

### 7.6 Later
A user-space log service reads the same ring when there is something it adds: keeping logs on Kura (phase 10) or the desktop's Logs app (phase 9). Nothing built now is thrown away. [decided]

---

## 8. The kernel panic screen [decided: page A, halt and wait]

### 8.1 Look (mockup "A. A report page")
The kernel clears the screen to `term_bg` and draws one page with its built-in bitmap font:

```
■ Sumi has stopped

  The kernel found an error it cannot recover from, so it stopped every core.
  Nothing else runs until the machine restarts. Unsaved work is lost.

  what    page fault in kernel mode: write to 0xffff800000042a10, page not present
  where   kernel/src/object/port.rs:412:17
  core    2 of 4        thread  nsd, pid 3, thread 1        uptime  14:07.312
  build   Sumi 0.1.0 · 2376f42 · built 7 Dec 2026

  last log lines
  843.002  apps      echo crashed (killed by 14); restart 2 of 5 in 200 ms
  …          (up to 20 lines from the ring)

  This report is kept in memory and shown at the next boot if the machine restarts
  without losing power. Serial has the same text.

  Press any key to restart.
```

Status row: `■ Sumi · sumi    kernel panic` with **"kernel panic" in the error colour on `face`: the only red on the page**; at the right `any key restarts`. Labels are dim (ANSI 8), the rest `term_fg`. [decided: content from the owner's list, page A, red only in the status line]

### 8.2 Behaviour [decided: halt and wait is the default]
- `sumi.panic=halt` (default): the page stays; the kernel polls the keyboard controller (ports 0x60/0x64) with interrupts off, and on any key restarts the machine.
- `sumi.panic=reboot:N`: the last line reads "Restarting in N s. Press any key to restart now." and counts down.
- Restart: the ACPI reset register if the FADT has one, else port 0xCF9, else the keyboard controller's reset (0xFE), else a triple fault. [proposal]
- Other cores are stopped first (built). The code allocates nothing and waits on no lock (built: the log lock is broken after other cores stop).

### 8.3 Content sources [proposal; builder details]
- *what*: the panic message (a Rust panic's message, or the CPU exception's decoded form). *where*: the panic location.
- *core, thread, uptime*: per-CPU data and the clock. The thread line names the process and pid when the panic happened on a user process's behalf; otherwise "kernel thread" and its name.
- *build*: version, short git commit and build date, passed in by xtask at build time.
- *last log lines*: the last 20 records of the ring (§7.2), read without locks; a record cut off mid-write is skipped.
- *backtrace*: later; symbol names need the kernel's symbol table in the image. A QR code (like Linux's drm_panic) is a later extra.

### 8.4 The kept report [proposal]
- At panic, the kernel writes the page's text into a small record (magic, boot id, checksum, the text) in one reserved page of RAM.
- At the next boot, if the record is valid, the boot log's second line is a warning: `last boot ended in a kernel panic after 14:07 (port.rs:412); bootlog --panic`, and the record is kept readable for `bootlog --panic` until the next panic. F12's `12 log` lights for it like any warning.
- Best effort: a firmware that clears memory, or a power cut, loses it. QEMU's reset keeps RAM, so it can be tested.
- [builder: how the page is found again across boots, e.g. a fixed physical address chosen from memory that is usable in every boot (Linux ramoops takes it as a boot option), excluded from the frame allocator.]

How others behave: Linux waits forever by default (`panic=N` reboots), keeps reports with pstore/ramoops and draws drm_panic pages; macOS restarts, keeps the log in NVRAM and reports at the next boot; Windows restarts and writes a dump; Fuchsia restarts and keeps a crash log for the "last reboot reason"; seL4's debug kernel prints and halts.

---

## 9. Borrowing the whole screen [decided: firm requirement; design proposal accepted]

### 9.1 Decided
A program started from a console borrows its whole screen: a pixel buffer and a raw key channel; told when it loses and regains the screen; Ctrl+Alt+Fn still switches; the console comes back intact on exit or crash; optional scaled low resolution and a 256-colour palette. Doom (7.5) depends on it. [decided]

How others do it: Linux's SDL on kmsdrm takes DRM master and puts the VT in graphics mode, and a program that dies there leaves the console dead; Genode gives every program its own framebuffer and input sessions from the GUI server (closest to this design); Fuchsia hands display ownership to one client; Redox's Orbital claims a console; DOS mode 13h wrote straight to video memory.

### 9.2 Asking [proposal]
- A program asks on its **job terminal connection** (§12.2): `Borrow { width, height, format, aspect }`. `width = height = 0` means the native screen size. `format` is 32-bit (the framebuffer's format) or 8-bit indexed with a 256-entry palette. `aspect` is `square` (default) or `4:3`.
- `consoled` accepts only from the **foreground job** and forwards the request to `dispd` with its screen number. A program with no console (in Suzuri, phase 9) is refused until phase 8 offers its own form.
- **Amended in plan 7c Task 7 (a departure from the first design):** the request carries one handle, a **quota of the borrowing job's**, and `dispd` makes the buffers against it (`vmo_create_charged`), so the job that borrows pays for them, never `dispd`. The job needs room for two buffers of ⌈width · height · bpp / 4096⌉ pages each (bpp 4 or 1; for 0 × 0, the screen's whole size); a quota that cannot pay is the kernel's error as a status. `consoled` forwards the handle with the request (`sumi-proto` `screen::Borrow`, `term::Borrow`).

### 9.3 What it gets [proposal]
All from `dispd`:
- **pixel buffers**: two memory objects of the requested size and format, so the program draws into one while the other is shown [builder: one or two];
- an **input channel**: raw key events (usage, press/release/repeat, modifiers) and raw mouse motion and buttons;
- a **control channel**: `Present(buffer, rects)` → `Presented` (pacing, like Wayland frame callbacks); `Lost`, `Regained`; `SetPalette(256 × RGB)`.

### 9.4 Scaling [decided: A default, B as an option]
- `dispd` picks the largest whole-number scale that fits and centres the picture; bars are ANSI 0. The program never scales.
- **A (default), square pixels**: 320×200 on 1920×1200 is ×6, edge to edge.
- **B (`aspect = 4:3`), tall pixels like a 1990s monitor**: 320×200 becomes 5× wide and 6× tall (1600×1200) with bars. [builder: the general rule, pixel aspect 6:5]
- At native size the scale is 1. **The status row is hidden while a screen is borrowed** (the whole screen means the whole screen). [decided, with §16.5's check]

### 9.5 Losing, regaining, ending [proposal]
- Switching away: `dispd` sends `Lost` and stops copying; `Presented` is not sent while lost, so a program pacing on it pauses by itself. Switching back: `Regained`, and `dispd` shows the latest buffer.
- **Ending is one path**: when the program exits, crashes or is killed, the kernel closes its channels; `dispd` sees them close and shows the console's own buffer again, which was never touched. Nothing to reset.
- **Take-back key: Ctrl+Alt+Backspace** ends the borrow for good: `dispd` closes its ends (the program sees the borrow end), shows the console, and `consoled` sends an interrupt event to the session, so the shell interrupts the foreground job as for Ctrl+C. "For good" holds for the job: `consoled` refuses that job's later `Borrow` (`UNAVAILABLE`) for the rest of its life, so a program that ignores the interrupt cannot paint the screen again (§16.5).
- A borrow also ends when its job **leaves the front** (another job, or none, is set in front): `consoled` sends `TakeBack` (plan 7c Task 7 fix, e62b586).
- When the foreground job ends, `consoled` restores the terminal (§12.5).
- No sound and no gamepad in phase 7. [decided: out of scope]

---

## 10. The terminal emulator: `sumi-term` [decided: trimmed `alacritty_terminal`]

### 10.1 Decided
- One shared crate for the consoles and Suzuri (phase 9). [decided, os-design §5.6]
- xterm-compatible, 24-bit colour, alternate screen, mouse reporting, correct Unicode widths, scrollback. [decided]
- The 16 basic colours and default foreground/background come from the theme; 256 and 24-bit colours are shown as asked. [decided]
- **Built on `alacritty_terminal`** (Apache-2.0), vendored like brush and trimmed. [decided]

How others do it: Fuchsia's virtcon uses `term_model`, a trimmed fork of Alacritty's core; Zed and Lapce embed `alacritty_terminal`; Linux's kernel console is a limited "linux" terminal; Redox and Genode have their own small parsers.

### 10.2 The vendored core [decided: trimmed; details proposal]
- `third_party/alacritty_terminal/` at a pinned upstream commit, with a `SUMI.md` listing provenance and patches, like `third_party/brush/`. Its licence and notice files stay with it.
- **Removed in our copy**: `tty/` and `event_loop.rs` (running a shell on Linux/macOS/Windows), `vi_mode.rs`, `term/search.rs`. That is about 40% of its source (about 150 KB of 396 KB on 2026-12-07) and drops `regex-automata`, `polling`, `rustix`, `rustix-openpty`, `signal-hook`, `libc` and `home`. What remains needs `vte`, `bitflags`, `unicode-width`, `arrayvec`, `base64`, `log` and `parking_lot`. `serde` stays off.
- Kept: terminal state and every escape sequence, the grid (rows, scrollback, reflow on resize), selection (used from phase 9), synchronised output (DEC mode 2026), bracketed paste, alternate screen, mouse modes, the kitty keyboard protocol's state.
- It needs `std`, so `consoled` is built after the `std` port (§20).

### 10.3 What `sumi-term` adds [proposal]
- **Keys to bytes**: xterm encoding with modifiers, application cursor/keypad modes; the kitty keyboard protocol later. Includes the keyboard layout (§6.2 point 5).
- **Line discipline** (cooked mode, §12.3), so Suzuri and the consoles share it.
- **Theme colours** from `sumi-style`.
- **Damage tracking**: which cells changed since the last draw.
- **A cell renderer**: draws cells into a pixel buffer with `fontdue` and JetBrains Mono at `FONT_MONO_PX`, with a glyph cache; shared by the consoles and Suzuri. Cursor blinks by default (desktop §5.1).
- `TERM=xterm-256color`, `COLORTERM=truecolor`; Sumi has no terminfo database. [proposal]
- Characters the font lacks take their correct width (`unicode-width`) and show a replacement box; fallback fonts are phase 9's. [proposal]
- Mouse events are reported to programs that ask for them; mouse selection and copy/paste wait for phase 9's clipboard service. [proposal]
- Scrollback with Shift+PgUp/PgDn (desktop §7.4) [builder: size, e.g. 10 000 lines].
- Host-tested: byte streams in, grid out; conformance cases from xterm's behaviour (vttest-style) [builder].

---

## 11. How a program starts, and streams [decided]

### 11.1 Built
Every process starts with one kernel-written message on `Handle(1)`: up to 64 named handles, with the names as the bytes (`spawn`, `sumi-abi`). Nothing else is passed today.

### 11.2 The start-up message [decided]
- The bytes carry the **handle names** (as today) plus the **arguments** (`argv`, the program's own name first), the **environment** and the **working directory**. All within one message's 64 KiB (Fuchsia's limit; Linux allows 2 MiB). A larger form (arguments in a memory object) can come later if it is ever needed. [builder: encoding, in `sumi-proto`]
- **Standard handle names** [decided]:
  - `fd:0`, `fd:1`, `fd:2` for stdin, stdout, stderr; any `fd:N` for redirections such as `3>file` and later POSIX descriptors;
  - `tty`, when started in a terminal (§12);
  - `ctl`, the process's control channel from whoever started it (§12.4);
  - `job`, only when the program may start programs of its own (no `APP`, §17);
  - `ns`, its namespace, as today; `debug_log` only for system services (§7.2).
- **The working directory is a path string** inside the process's own namespace, not a directory handle. Linux and Plan 9 keep it in the kernel; Fuchsia keeps a string beside the namespace; WASI has only preopened directory handles. On Sumi the namespace already limits what a process can name, so a string grants nothing extra, and `getcwd` and `std::env::current_dir` want a path. [decided]
- `sumi-rt` and `std` (§15) read it at start; `std::env::args`, `vars`, `current_dir` and `std::io::stdin/stdout/stderr` come from it.

### 11.3 The stream object [decided: a kernel stream object]
A new kernel object, Zircon's socket in stream mode:
- `stream_create` returns two connected ends. Each direction has a byte ring of fixed capacity (about 64 KiB [proposal]), charged to the creating job (the hardening round's rule for queued channel messages).
- `stream_write` writes as much as fits and returns the count (`ShouldWait` when full); `stream_read` reads what is there (`ShouldWait` when empty).
- Signals `READABLE`, `WRITABLE`, `PEER_CLOSED`. An end dies when its last handle closes, so a pipe's reader sees end of input only when every writer (every duplicate of the write end) is gone.
- A pipe gives the write end with `WRITE` only and the read end with `READ` only (rights shrink by duplicate). [proposal]
- Later it backs POSIX pipes, local sockets and TCP connections from the network service.
- About 400 lines of kernel; it is phase 7's new kernel object [proposal: after the framebuffer and log objects, §20].

How others do it: Linux and Plan 9 have kernel pipes (a 64 KiB ring on Linux); Zircon added sockets beside channels for exactly this; Redox has a kernel pipe scheme; Genode and seL4 build shared-memory rings in user space.

### 11.4 Files as streams [proposal]
An `fd:N` that is a file is a file connection (the existing file protocol through `nsd`, and `ramfsd`'s, §14.3), not a stream; `std` and `sumi-posix` treat both behind one descriptor type. [builder]

---

## 12. The terminal, Ctrl+C and job control [decided]

### 12.1 Decided
Ctrl+C and Ctrl+Z as on Unix without Unix signals; the terminal tells Fude and Fude acts on the foreground job; Ctrl+C sends an interrupt a program may catch, a second Ctrl+C kills; Ctrl+Z suspends; `fg`, `bg`, `jobs` as in bash (Fude spec §4). Job suspend was moved here from phase 6. [decided]

How others do it: Linux has a kernel pty with line discipline, termios, sessions and process groups, and signals the foreground group; Fuchsia's pty is a user-space service whose events (interrupt, suspend, hang-up) go to the active client, with no signals; Plan 9 sends notes a program may catch; Windows delivers Ctrl+C as a console control event on a new thread; Redox emulates termios and signals in relibc; Genode has a terminal session without job control.

### 12.2 Two kinds of terminal connection [decided]
`consoled` is the terminal. It serves two kinds of connection:
- **Session connection**, held by the shell (handed to it by `logind` as its `tty`):
  - `OpenJob` → a fresh stdin read end, stdout and stderr write ends, and a job connection, for one new pipeline;
  - `SetForeground(job)`;
  - window size and size changes;
  - events: **interrupt** (Ctrl+C), **suspend** (Ctrl+Z), **quit** (Ctrl+\\), **take-back** (§9.5, reported as interrupt).
  Its closing is the hang-up (§12.6).
- **Job connection**, held by the programs of one job (as their `tty`): window size and changes; terminal modes; `Borrow` (§9); and `OpenInput`, a key-input stream for programs whose stdin is not the terminal (Unix's `/dev/tty`: `ls | fzf`, `cmd | less`, `vim -`). Mode changes, `OpenInput` reads and `Borrow` work only while the job is in front. [proposal: that rule; `OpenInput` is the designer's call after the builder check]

### 12.3 Modes and the line discipline [decided: in the console]
- Modes are a small termios-like set: **canonical** (line editing), **echo**, **keys as events** (Ctrl+C, Ctrl+Z, Ctrl+\\ become session events rather than bytes), **newline mapping** on output. [proposal: the set]
- Cooked mode is done by `consoled` (code in `sumi-term`): echo, backspace, Ctrl+U, Ctrl+W, and **Ctrl+D at the start of a line ends input**: `consoled` closes that job's stdin write end, so the job reads end of input. Because stdin is per job, closing it affects only that job. [proposal]
- Programs with their own line editor (Fude, editors, Claude Code) switch to raw mode. In raw mode Ctrl+C is the byte 0x03 for the program, as on Unix.

### 12.4 Ctrl+C [decided: through the shell]
- In "keys as events" mode, Ctrl+C sends **interrupt** to the session's holder (the shell). Fude then:
  1. sends `Interrupt` on the `ctl` channel of each process it started in the foreground job **if that process said at start that it handles interrupts**;
  2. otherwise kills the job at once (the Unix default for SIGINT);
  3. on a second Ctrl+C, kills the job.
- Killing a job ends everything under it, grandchildren included. A program like `make` that handles `Interrupt` passes it to its own children.
- **The `ctl` protocol** [proposal]: from the process, once at start, `HandlesInterrupts`; from the starter, `Interrupt`. `std` gets a Sumi extension to opt in and receive interrupts (e.g. `std::os::sumi`) [builder: the API]. Without opting in, a program is simply killed, so most programs need nothing.
- Ctrl+\\ (quit) kills the foreground job at once. [proposal]

### 12.5 Input, background jobs and restoring the terminal [decided]
- Key input goes **only to the foreground job**: into its `OpenInput` stream if a program of the job has one open, otherwise into the job's stdin. [proposal: the choice between the two] A background job that reads just waits (Unix's SIGTTIN, without a signal). Background jobs may write output, as on Unix by default.
- When the foreground job ends, `consoled` restores the terminal: modes back to canonical, echo and keys-as-events, the alternate screen left, the cursor shown, any borrow ended. [proposal]

### 12.6 Hang-up [decided]
If a console ends (crash, or the session ends), the session connection closes and the shell exits; `logind` kills the session's job, so nothing keeps running on a dead terminal. Keeping work alive after logout (`nohup`, `disown`) is later.

### 12.7 Ctrl+Z: job suspend in the kernel [decided: Zircon-style tokens]
- `job_suspend(job)` returns a **suspend token**. While any token for a job is open, every thread in its subtree is stopped (it does not run; waits it is in stay pending). **Closing the token resumes it.** [decided]
- So if the shell dies, its stopped jobs resume rather than stay frozen forever (Unix needs "orphaned process group" rules for this).
- `fg` closes the token and sets the job in front; `bg` closes it and leaves the job behind; `jobs` shows it as stopped while the shell holds a token.
- [builder: needs `MANAGE` on the job; interaction with the deferred-work thread and with threads in the middle of a system call (stop at the next return to user mode).]

---

## 13. Fude on Sumi [decided: brush, option B; plumbing below]

Decided before this talk (Fude spec §6, host notes): Fude is built on brush; a `target_os = "sumi"` branch in brush's platform layer; a launcher returning `ChildProcess::from_future`; tokio with `rt`, `sync`, `macros`, `io-util` only; a small brush patch giving such children an ID for `$!`, `jobs`, `fg`, Ctrl+Z; brush's own `vt` editor first, reedline later.

Plumbing, following from §11–12 [proposal]:
- **brush patch** (listed in `third_party/brush/SUMI.md`): the `sumi` platform branch (modelled on brush's WASI branch: tokio's small subset; `uucore` with `format` only, for `printf`), and job IDs for launcher children (the Sumi pid from `spawn`).
- **The Sumi launcher** (`fude/`): each pipeline gets a new job (no `APP`, a cap, §17) and `OpenJob` streams from the terminal; pipes between stages are stream objects; redirections pass file connections as `fd:N`; it keeps each process's `ctl` channel and handle for Ctrl+C, holds suspend tokens for Ctrl+Z, and closes them for `fg`/`bg`.
- **Narrowing**: `only` folders become a narrower namespace view from `nsd`; `net` waits for phase 11 and says so. Peek's tracking maps to the process handles the launcher holds.
- **The line editor** talks to the console through the session connection (raw mode, size, events).
- **The dependency tree mostly trims itself** on Sumi: brush skips `nix`, tokio's process and signal parts and `uucore`'s signal code off Unix and Windows. Trimming further and `cargo vendor` stay deferred until we see what Sumi builds. [decided: "for later"]
- The host channel (desktop §8.13) and reedline on Sumi stay later (phase 9, and after crossterm's patch).

## 14. Day-one tools and RAM storage

### 14.1 Day-one tools [decided: C — a Sumi set now, uutils later]
- A small set on `std`, each about 50–300 lines: `ls`, `cat`, `head`, `tail`, `wc`, `grep` (on the `regex` crate), `sort`, `uniq`, `cut`, `tr`, `tee`, `env`, `sleep`, `ps`, `mkdir`, `rm`, `cp`, `mv`, `touch`, `id`, `whoami`, `uptime`, `clear`, `reset`, plus Sumi's own: `devctl`, `bootlog`, `passwd`, `sudo`. [proposal: the list; builder may trim]
- Their argument parsers generate Fude's completion files with descriptions (Fude spec §4, host notes §6). [proposal; builder: parser crate]
- Builtins already cover `echo`, `printf`, `test`, `cd`, `pwd`, `kill`, `jobs`.
- **Later:** uutils once `std` is complete (phase 12) or the POSIX layer exists (phase 13); `awk` from the original C "one true awk" once the C library grows. [decided]

### 14.2 Why not uutils now
`uucore` is full of Unix-or-Windows code, so each tool is a porting job of unknown size, and it does not cover `grep`, `sed` or `awk`.

### 14.3 `ramfsd`: `/tmp` and home folders in RAM [decided]
- A small file service serving `/tmp` and `/home`, seeded at boot from the ramdisk (for example a default `~/.config/fude/init`), lost at shutdown. Kura replaces it in phase 10. [decided]
- `/home/<user>` is created at boot for each account `accountd` lists, owned by that user, mode 0700. [proposal]
- Files carry owner, group and mode, checked against the stamped identity (the planned file exception to "services decide by capability"). [proposal]
- Memory is charged to `ramfsd`'s job with a per-user limit, so one user cannot fill it for everyone. [proposal; builder: numbers]

---

## 15. Building `std` [decided: option a now, c later]

### 15.1 The facts
Stable Rust cannot build `core` or `std` for a target it does not ship; custom targets and `-Zbuild-std` are nightly-only. `x86_64-unknown-none` is soft-float, so float-heavy code (fonts, the terminal, `dispd`) also wants a target of our own with SSE.

### 15.2 Decided
- **A pinned nightly for `std` programs only.** The kernel, `sumi-rt` and the existing `no_std` services stay on 1.98 stable and `x86_64-unknown-none`. [decided]
- `std` programs (`dispd`, `consoled`, `logind`, `accountd`, `privd`, `ramfsd`, Fude, the tools, `sumi-posix`) build for **`x86_64-unknown-sumi`**: a target JSON with `os = "sumi"`, SSE enabled, `panic = abort`, built with `-Zbuild-std=std,panic_abort`. [decided; builder: the JSON's details]
- **Sumi's part of `std`** is a small set of files kept in the repository (`third_party/rust-std-sumi/` [proposal]) that xtask lays over that nightly's library sources; Rust itself is not rebuilt. The nightly's date is pinned and bumped on purpose. [decided]
- **Later: upstream a tier 3 target** (Motor OS's route, 2025) once Sumi's system calls settle, around phase 12. It still needs nightly to use, but removes the overlay. [decided]
- Panics abort at first; no unwinding. [proposal]

How others did it: Redox kept its own Rust toolchain for years and is now an official target; Fuchsia was official early; Hermit and Motor OS are tier 3 targets used through nightly `-Zbuild-std`; Theseus uses nightly throughout.

### 15.3 What the partial port covers [decided scope, 2026-12-06; details proposal]

| `std` part | On Sumi |
|---|---|
| alloc | `sumi-rt`'s heap |
| threads, thread-locals | `thread_create`, `set_fs_base` |
| `Mutex`, `Condvar`, `Once` | futexes |
| `time` | `clock_get` (monotonic); `SystemTime` from the wall clock once `/dev/rtc0` exists (§6.2) |
| `env` (args, vars, current dir) | the start-up message (§11.2) |
| `io` (stdin, stdout, stderr) | `fd:0–2` streams |
| `fs` | file connections through `nsd` (ramdisk) and `ramfsd` |
| `process` | `spawn` with the start-up message; exit status from `process_status` |
| `net` | unsupported until phase 11 |

What needs it: brush's Sumi branch, tokio's small subset, the trimmed Alacritty core. None needs Unix APIs. reedline's terminal crate (crossterm) needs a patch, which is why Fude starts with brush's own editor.

---

## 16. Accounts, login and the privilege service [decided]

### 16.1 Decided before this talk
Unix-style users and groups; root with SIP; an `admin` group whose membership anyone may query (desktop §8.12 A1–A2); the admin prompt drawn by the system, granting one action (A3); `sudo` through a service, never setuid (security §2.4); only holders of the identity authority with `SPAWN_AS` start processes as someone else (security §3.6); driver restart is a control connection held only by the privilege service, with one-use grants and a policy file per action (hardening §5); never a root check as a gate.

How others do it: Linux and Redox keep `/etc/passwd`, `/etc/group` and a root-readable `/etc/shadow`, with getty → `login` (as root) → PAM, setuid `sudo` and polkit's per-action policies; macOS has `opendirectoryd` owning the records, `loginwindow`, Authorization Services with named rights and system-drawn prompts; Windows has the SAM, Winlogon with Ctrl+Alt+Del as a key only the system receives, and UAC's secure desktop; Fuchsia has no users.

### 16.2 `accountd` [decided]
- Owns users, groups and password hashes. **No other process ever reads a hash, root included.**
- Three kinds of connection:
  - **query** (anyone): names ↔ ids, groups, membership (A2);
  - **verify** (only `logind` and `privd`): checks a password; rate-limited, with a growing delay after failures [builder: numbers];
  - **admin** (only `privd`, which hands out one-use grants on it): add and remove users, change group membership, set another user's password.
- A user changes their own password with `passwd`: `accountd` checks the old password itself and needs no admin. [decided]
- Storage: passwd/group-style text files (`jeff:1000:1000:Jeff:/home/jeff:/bin/fude`, `admin:10:jeff`) and a separate hash file that only `accountd`'s namespace contains. Uids: 0 root, 1–999 system, 1000 and up people. [decided]
- **Argon2id**, parameters stored in each hash so they can be raised later. Measured under QEMU: the builder picks the strongest setting that keeps a login under about a second under TCG. [decided]

### 16.3 The first account [decided]
- A host-side accounts file (not in git, e.g. `conf/accounts.local` [builder]) holds the owner's account; `cargo xtask` hashes the password on the Mac and writes the files into the ramdisk.
- Changes while running last until reboot.
- The test configuration has its own test user with a known password.
- **Root exists but cannot log in** until an admin sets its password (macOS does the same). Services keep running as root for now. The owner's account is in `admin`.
- Phase 10 moves the files to Kura, and an empty disk gets a first-boot setup.

### 16.4 `logind`: login on every console [decided]
- `logind` holds the identity authority (`SPAWN_AS`), a verify connection, and a job handle with `APP` for sessions. **Consoles never hold the identity authority**: they parse whatever programs print and are the last place for that power.
- `consoled` hands its session terminal to `logind`, which runs the dialogue itself (desktop §7.3, mockup 04): `Sumi 0.1.0 on sumi, console 2`, a blank line, `sumi login:`, `password:` (no echo). A failure prints `login incorrect` after a delay.
- On success it starts a **session**: a new app (§17) whose job holds the user's shell, started as the user (`shell` field, `/bin/fude` by default) with:
  - the session terminal connection as `tty`, and `fd:0–2` from a first `OpenJob`;
  - the user's namespace: home, `/tmp`, programs (`/bin`), and the services a user gets (`accountd` query, `privd` requests, the device list) [builder: exact view];
  - `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `TERM`, `COLORTERM`; working directory = home.
- When the shell ends, `logind` kills the session's job and shows the login again. The "last login" line is left out until there is persistent storage (desktop §8.1).
- **The trusted mark**: while `logind` or `privd` holds a terminal's input, `dispd` shows `■ login` or `■ admin` in the status row. Programs cannot draw the status row, so a fake login prompt lacks the mark. Lighter than Windows' Ctrl+Alt+Del; the same purpose. [decided]

### 16.5 `privd`: one-action grants [decided]
- `privd` holds the control connections: `devd`'s `/admin/devices`, `accountd`'s admin connection, and later `init`'s service control and `dispd`'s settings. It also holds the identity authority, for `run-as-root` only. [proposal: the latter]
- **Asking**: a program sends `Request(action, target)`, for example `devices.restart /dev/kbd0`. `privd` reads the requester's identity and app from the stamp, looks up the policy, shows the prompt if the policy wants one, checks the password through `accountd`, obtains a one-use connection from the owning service (`devd`'s `Grant { name, action }`, built in the hardening round), and hands it over.
- **Which screen**: `privd` asks `logind` which session (and so which screen ticket) the requester's stamped app id belongs to; `logind` answers on a connection only `privd` holds. A request from outside any session (a system service) prompts on the screen in front. A `tty` handle passed by the requester is never used to choose, since a program could serve its own. [proposal, the designer's call after the builder check]
- **The prompt on consoles is drawn by `dispd`** as a small box over the current screen, including a borrowed screen: title "Administrator permission", naming the program, the user and the action (the console form of mockup 13). Keys go to it until it closes. On consoles and, in phase 8, the desktop alike, only the display manager draws it. [decided] This replaces A4's "asks in the terminal".
- **Over a borrowed screen** [decided after the builder check]: the status row is hidden while a screen is borrowed (§9.4), so a borrower could paint a fake box and a fake row. Therefore:
  - when `dispd` draws a real admin box over a borrowed screen, it also brings the status row back, showing `■ admin`;
  - **Ctrl+Alt+Backspace is the check**: a real box belongs to `dispd` and stays (the borrow ends underneath it); a fake one vanishes with the borrow. The user documentation says so: "a real admin prompt survives Ctrl+Alt+Backspace". Rejected: keeping the row visible always (Doom drops to ×5); accepting the gap.
  - A login prompt cannot appear over a borrowed screen: the borrower is inside a session already.
- **The policy file**: one line per action, for example
  ```
  devices.restart   group=admin  password=yes  remember=5m
  accounts.change   group=admin  password=yes  remember=0
  run-as-root       group=admin  password=yes  remember=5m
  ```
  `remember` is sudo's "don't ask again for 5 minutes", for that user in that session [proposal: per session]. Root asks the same way; the policy may say `user=root password=no`. [decided]
- **`sudo cmd`** is the `run-as-root` action [decided]: `sudo` sends its own job handle (no `APP`), namespace, `tty`, `ctl` and `fd:N`; `privd` starts `cmd` as root inside the caller's job, so Ctrl+C and the session's caps apply. Root's power is file ownership only, since services decide by capability. [proposal: the mechanics]
- First actions: `devices.restart` (`devctl restart kbd0`), `accounts.change`, `run-as-root`. [proposal]
- **Invariant** (hardening §5): services decide by capability; only `privd` decides by user and group. Files (`ramfsd`, later Kura) are the planned exception.

---

## 17. Apps and the shell [decided: B]

- Services and supervised programs are each their own app, as the hardening round builds them.
- **Each login session is one app**, started by `logind` (which holds `APP`); a second console is a second app.
- **Commands typed in a session share the session's app.** The shell's job handle has no `APP`. Each pipeline still gets its own job, for Ctrl+C, Ctrl+Z and a memory cap.
- **The shell itself sits in a small leaf job with a reserve**, so a runaway `cargo build` hits its pipeline's cap and cannot starve the shell. [proposal: the mechanism, as the hardening round's supervisors]
- The session's `nsd` allowance is sized for heavy use in the config. At most five sessions per user exist before the desktop. [proposal]
- Why: `while true; do sleep 999 & done` must not mint apps (each with a full allowance), which is the hole the hardening round closed. Linux with systemd keeps typed commands in the session scope; macOS counts command-line tools against the terminal app; Fuchsia runs a shell's commands in the shell's job.

**Note for phase 8** [decided: record it]: desktop apps are started by a launcher service that holds `APP`, so each is its own app. The owner will want a way to start a real app from the shell (`open Files`, `app run claude`) through that launcher; the launcher then needs a per-user limit on how many apps a user may start.

---

## 18. Phase 7.5: the C library and Doom [decided: musl over `sumi-posix`]

### 18.1 Decided
Doom is the original C code through a doomgeneric-style port; it uses a minimal C library, not a Rust port, that grows toward phase 13's POSIX layer; the WAD is the owner's own copy from the ramdisk, never shipped. [decided, os-design §7.5] **The C library is musl over a Rust layer, `sumi-posix`.** [decided]

How others did it: Redox wrote relibc in Rust; Fuchsia forked musl and replaced its system calls; seL4 uses musl with a user-space layer answering its Linux calls; Genode ported FreeBSD's libc; SerenityOS and Haiku wrote their own.

### 18.2 musl [proposal: details]
- musl at a pinned release (MIT), built by xtask with the Mac's clang into a **sysroot** (headers, `libc.a`, start files) in the build folder.
- All of musl's system calls go through one file, `arch/x86_64/syscall_arch.h`; our copy makes `__syscallN` call `__sumi_syscall(n, a, b, c, d, e, f)` instead of the `syscall` instruction. That is the only change to musl. [proposal]
- The start file is Sumi's: it reads the start-up message (§11.2) through `sumi-posix`, builds `argc`, `argv`, `envp` and descriptors 0–2 from `fd:0–2`, then calls musl's `__libc_start_main`. [proposal]

### 18.3 `sumi-posix` [proposal]
- A Rust static library, `no_std` on `sumi-rt`, built for `x86_64-unknown-sumi` so C and Rust agree on SSE.
- It answers Linux system calls in Sumi terms. It keeps a descriptor table over Sumi handles (streams, file connections, the terminal).
- For Doom, about 15 calls [builder: exact list from a trace]: `open`/`openat`, `read`, `write`, `readv`/`writev` (musl's stdio), `lseek`, `close`, `fstat`/`stat`, `mkdir`, `unlink`, `rename`, `mmap`/`munmap` (anonymous memory through memory objects; `brk` refused so musl's allocator uses `mmap`), `clock_gettime`, `nanosleep`, `exit_group`, `ioctl(TIOCGWINSZ)` (for `isatty`), `arch_prctl(ARCH_SET_FS)` and `set_tid_address` (musl's start), `getpid`, `getrandom`.
- Anything else returns `ENOSYS`. Phase 13 adds the rest: threads (`clone` over `thread_create` and futexes), spawn, and fork and signal emulation.
- It speaks Linux's numbers and struct layouts, in user space only; the kernel is not bent.

### 18.4 Doom's platform functions [proposal]
The six doomgeneric functions (`DG_Init`, `DG_DrawFrame`, `DG_SleepMs`, `DG_GetTicksMs`, `DG_GetKey`, `DG_SetWindowTitle`) are written in Rust, in `sumi-posix` or a small `doom-sumi` crate, on the screen-borrowing protocol (§9): 320×200, 32-bit, square pixels by default; keys from the raw input channel.

### 18.5 Licences and the WAD [decided: GPL not in the repository; mechanics proposal]
- **Doom's GPL source is fetched by xtask at a pinned commit into a folder git ignores**; it is never committed. An image containing Doom is a local build only.
- The WAD comes from a host path the owner names in a local, git-ignored config, into the local image's ramdisk; never into the repository or a shared image.
- Done when Doom runs, and quitting or crashing it returns the console intact. [decided, os-design §7.5]

### 18.6 Toolchain [proposal]
The Mac's clang (`--target=x86_64-unknown-linux-musl`-style flags against our sysroot, `-ffreestanding` not needed) compiles C; `rust-lld` links `crt` + objects + `libc.a` + `libsumi_posix.a`. xtask drives it [builder: through the `cc` crate or direct commands]. No new host tools.

---

## 19. Kernel changes in phase 7 [proposal: the list follows from the decisions]

1. **Framebuffer object** and the handover/take-back (§6.2 point 3).
2. **Log ring** with levels, tags and a log-reader object (§7.2); the panic page reads it (§8).
3. **Panic screen** page, `sumi.panic=`, restart paths, the kept report (§8).
4. **Stream object** (§11.3).
5. **Job suspend tokens** (§12.7).
6. **Start-up message** carrying arguments, environment and working directory (§11.2): `spawn` already takes arbitrary bytes; only the encoding and the `sumi-rt` side are new [builder: whether the kernel changes at all].

New invariants for `docs/invariants.md` (written as built):
- Only `dispd` reads input devices; programs get keys only from the screen in front.
- A borrowed screen returns when its channels close; nothing else needs to happen.
- Only `logind` and `privd` hold the identity authority; a console never does.
- Password hashes never leave `accountd`, root included.
- Services decide by capability; only `privd` decides by user and group (files excepted).
- Key input reaches only the foreground job (its `OpenInput` stream, else its stdin).
- A suspended job resumes when its last suspend token closes.
- No program in a login session holds a debug-log handle.

## 20. Order of work [proposal; the plan decides]

Phase 7 starts after the hardening round has merged: it relies on the `APP` right, job reserves and `devd`'s control connection with grants, which are hardening tasks 5–8 (not all built when this was written).

1. The copy-cost measurement (§6.4) (go given).
2. Renames of phase 6 programs (§4).
3. Kernel: framebuffer object, log ring and reader, panic screen, stream object, job suspend.
4. `std`: the target, the overlay, xtask's second toolchain; the start-up message in `sumi-rt` and `std`.
5. `sumi-term` (vendored, trimmed core; renderer; line discipline), `dispd`, `consoled`, the F12 screen, the `rtc` driver.
6. `accountd`, `ramfsd`, `logind`, `privd`, the `dispd` admin box.
7. Fude on Sumi: brush patch, launcher, pipes, job control; the day-one tools.
8. Phase 7.5: musl sysroot, `sumi-posix`, Doom.

## 21. Testing [proposal]
- Host tests: `sumi-term` (byte streams → grids; keys → bytes; the line discipline), the start-up message encoding, `accountd`'s files and rate limiting, the policy file parser, the panic page's text layout, `sumi-posix`'s descriptor table, Fude's launcher with a fake spawner (as on the host today).
- In-QEMU tests: a console cannot set `■ login`; a fake box drawn by a borrower vanishes on Ctrl+Alt+Backspace while `dispd`'s stays; stream object (partial writes, full ring, peer closed, rights); job suspend (tokens, resume on close, shell death); the framebuffer handover and take-back after `dispd` dies; F12 sees a system log line and not a session's; a borrower killed mid-frame returns the console; Ctrl+C reaches an opted-in program and kills one that did not; login with the test user, wrong password delay, `privd` grant used once; a full pipeline `ls /bin | grep d | wc -l`.
- Doom: boots to the title screen and returns on quit (a scripted key sequence).
- Every QEMU test bounded in time, as now.

## 22. Deferred, with where they go
- User-space log service: phase 9 (Logs app) or 10 (Kura).
- Panic backtrace with symbols, QR code: later.
- Mouse selection, copy/paste between consoles: phase 9 (clipboard).
- Fallback fonts (CJK, emoji): phase 9.
- reedline on Sumi (crossterm patch): after the console works.
- uutils: phase 12–13. `awk` (one true awk): after the C library grows.
- Trimming Fude's dependency tree further, `cargo vendor`: at the Sumi port, as needed. [decided: "for later"]
- `nohup`, `disown`, work surviving logout: later.
- First-boot account setup and persistence of accounts, home folders and settings: phase 10.
- Upstreaming `x86_64-unknown-sumi` as tier 3: around phase 12.
- Desktop on F6 and borrowing from Suzuri: phase 8.
- A launcher service starting apps from the shell, with a per-user app limit: phase 8 (§17 note).
- The kitty keyboard protocol in `sumi-term`'s key encoding: later.

## 23. Left to the builder
- Message encodings (`dispd`'s screen protocol, the terminal protocols, `ctl`, the start-up message, `privd` requests).
- Ring, scrollback and stream sizes; Argon2id parameters (measured); `accountd`'s rate-limit numbers; `ramfsd`'s per-user limit.
- The target JSON's details; the nightly date; the overlay's layout.
- How the kept panic page is found across boots.
- Whether `consoled`'s screen buffers are double-buffered; whether a borrower gets one or two buffers.
- The status row's exact layout of `12 log` and the `■ login` / `■ admin` marks, keeping desktop §7.2's strip.
- The tool list's final cut and the argument-parser crate.
- How `bootlog` (a user command) reads the system log (§7.5).

## 24. Decisions log

| Topic | Decision | By |
|---|---|---|
| Console processes | One process per console | owner |
| Display manager | Sole reader of keyboard and mouse; owns switch keys, F12, status row, admin box | designer, accepted |
| Pixels to the screen | Copy changed rectangles; measure first (go given; targets 20/30/100 ms); direct mapping only if needed | owner (measure, go), designer (copy first, targets) |
| Fake admin box over a borrowed screen | Row hidden while borrowing; real box brings the row back; Ctrl+Alt+Backspace is the check | owner |
| Trust marks | Set only by `logind` and `privd` through screen tickets; never by a console | designer (builder check) |
| `/dev/tty` | Job connection's `OpenInput`; keys only to the foreground job | designer (builder check) |
| F6 before phase 8 | `6 —`, key does nothing | designer, accepted |
| System log | Kernel ring now, log service later on top | owner |
| F12 screen | `consoled` in read-only log mode; unseen warnings light `12 log` | designer, accepted |
| Panic screen | Report page A; red only in the status row | owner |
| Panic behaviour | Halt and wait for a key by default; `reboot:N` option; report kept across warm restart | owner (default), designer (rest) |
| Borrowing the screen | Ask on the job terminal connection; buffers, raw input, control channel from `dispd`; ends when channels close; Ctrl+Alt+Backspace takes it back | designer, accepted |
| Borrowed scaling | Square pixels filling by default; 4:3 tall pixels as an option | owner |
| Terminal emulator | `alacritty_terminal`, vendored and trimmed, behind `sumi-term` | owner |
| Start-up message | Arguments, environment, working directory and named handles (`fd:N`, `tty`, `ctl`, `job`, `ns`) | owner |
| Working directory | A path string in the process's namespace | owner |
| Pipes | Kernel stream object | owner |
| Terminal | Console is the terminal; session and job connections; line discipline in the console; input only to the foreground job | owner |
| Ctrl+C | Through the shell; interrupt to opted-in programs, else kill; second Ctrl+C kills | owner |
| Ctrl+Z | Kernel job suspend with tokens | owner |
| Day-one tools | Small Sumi set now, uutils later, one true awk after the C library | owner |
| RAM storage | `ramfsd` for `/tmp` and home folders, lost at shutdown | owner |
| `std` | Pinned nightly for `std` programs only, overlay of Sumi's files; tier 3 upstream later | owner |
| Accounts | `accountd` keeps hashes to itself; query, verify and admin connections | owner |
| First account | From a host-side file into the ramdisk; root cannot log in | owner |
| Login | `logind` holds the identity authority, runs the dialogue, starts sessions | owner |
| Trusted mark | `■ login` / `■ admin` in the status row | owner |
| Admin prompt on consoles | Drawn by `dispd` as a box over the screen | owner |
| Privilege service | `privd`, one-action grants, policy file with `remember` | owner |
| `sudo` | The `run-as-root` action, run inside the caller's job | owner (action), designer (mechanics) |
| Apps and the shell | One app per login session; capped job per pipeline; shell has no `APP` | owner |
| Phase 8 note | Launcher service with `APP` for apps; a way to start apps from the shell; per-user app limit | owner |
| C library | musl over a Rust `sumi-posix` | owner |
| Doom source | Fetched at build time, never committed | designer, accepted |
| Names | Descriptive service names (`dispd`, `consoled`, `accountd`, `logind`, `privd`, `ramfsd`; `init`, `supervisor`, `nsd`, `devd`); ink names only for Fude, Kami, Kura, Suzuri | owner |
