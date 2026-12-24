# Sumi — Style, Consoles and Desktop Design

Status: approved by the owner · 2026-12-06. Round 2 (Sumi menu, launcher, Settings, Devices, administrators, Files:
§8.4, §8.5, §8.10–8.13) and the logo (§5.5) approved by the owner the same day.
Builds on: `2026-12-06-os-design.md` (§1, §5.6, §5.10, §7). Where this document and that one differ,
this one wins for everything about the look, the consoles and the desktop.
Amended 2026-12-11 (owner, Kura design talk): programs for everyone are installed in `/applications` (was `/apps`), and each
user may install their own in `~/applications`, shown in their launcher and in Files; how a program asks for a file (a picker,
per-program sandboxes) is an agenda item of the graphical-API talk (phase 10 design §11).

Mockups: `2026-12-06-desktop-mockups/` next to this file (`index.html` to open in a browser, plus PNG renders
in `png/` at the real 1920×1200 pixel size). Where the text and a mockup disagree, the text wins.
This document describes what to build, not when: each phase's implementation plan is written when that phase comes
up (OS design §7), and draws the relevant parts from here. [proposal]

Markers used in this document:
- **[decided]**: decided by the owner in conversation.
- **[proposal]**: the designer's call, open to correction.
- **[builder]**: explicitly left to whoever builds it.
- **[open: phase 4]**: depends on the IPC / handles / memory-object design that phase 4 has not done yet.

---

## 1. Intent and why

Sumi is the owner's daily-use operating system: shell, coding, Claude Code, later a browser. Most of
the day is spent in terminals, so the text consoles (Ctrl+Alt+F1–F5) and the desktop's terminal
matter as much as the desktop itself. [decided, from the OS design]

The owner loves the look and feel of **Windows 95/98/2000, Mac OS 9 and older Linux desktops**, not to
copy them, but because they were **"clear and without faff"**: you could see what was there and what
would happen. [decided] Sumi's style should give that same clarity, in its own identity drawn from
**sumi-e** (Japanese ink painting): many shades of grey made by diluting one ink, and a single red seal
stamp as the only colour accent.

**One style system covers everything you see**: the boot screens, the text consoles and the desktop. A
console must never look like a legacy afterthought next to a polished desktop. [decided]

The desktop is also a **platform**: other people's programs must be able to do things like xsnow
(drawing on top of the windows), xkill (click a window, end its program), tray icons and helper
windows, through a public, robust programming interface. [decided]

## 2. Goals, non-goals, anti-goals

### Goals
1. One theme-driven style for boot, consoles and desktop: grey ink tones, raised/sunken edges, one red seal accent. [decided]
2. Themes: every colour and font comes from a theme; the default theme is "Sumi". Users can switch or edit themes. [decided]
3. Boot shows either a graphical screen (logo + honest progress bar) or a Linux-like log. [decided]
4. Text consoles F1–F5 with a status row at the bottom that matches the desktop's bar. [decided]
5. A desktop with a bottom bar, virtual desktops, free-floating windows, keyboard-first control on the Super key. [decided]
6. A basic terminal app first (one shell per window), built so tabs can be added later. [decided]
7. A public graphics interface (programs draw their own content; the desktop composites and draws window frames)
   that can express normal windows, helper windows, popups, overlays, desktop-layer drawings, panels and
   tray icons, and lets permitted programs query and manage windows, including the owning process of each window. [decided]

### Non-goals (for now)
- Tiling window management (designed for as a later setting, not built). [decided]
- Terminal tabs and splits (later; the terminal is structured to allow tabs). [decided]
- Multiple monitors, HiDPI scaling, drag-and-drop between programs, input methods for Asian languages,
  accessibility tooling, notifications. The interface leaves room for them (see §9.11); none are built in phases 8–9. [proposal]
- More than one logged-in desktop session at a time (no fast user switching). Other users use the consoles. [proposal]
- GPU acceleration (unchanged from the OS design).

### Anti-goals (failure even if it "works")
- **Faff**: decoration without purpose, animation, blur, translucency, gradients, splash screens that hide what is happening,
  progress bars that lie.
- **Inconsistency**: a console, a window frame or a program that does not take its colours and fonts from the theme.
- **Pure black or pure white** anywhere in the default theme. [decided]
- **A desktop the system depends on**: consoles and login must keep working when the desktop is off or broken.
- **Trusting what programs say about themselves** for security-relevant facts (which process owns a window, who the user is).
- **Ambient authority**: a program that can see or control other windows without having been given that capability.

## 3. Constraints

- Software rendering only, in QEMU (TCG on Apple Silicon) first. Every visual choice must be cheap to draw: flat fills,
  1-pixel lines, no per-pixel effects other than text anti-aliasing and the alpha of overlay surfaces. [decided: OS design]
- Fonts: OFL or more permissive. Default fonts: **JetBrains Mono** (OFL) and **IBM Plex Sans** (OFL). [decided / proposal, see §5.3]
- Text rendering in userspace uses `fontdue` (grayscale anti-aliasing, no hinting). Text at 13–14 px is therefore slightly
  soft compared with macOS/Windows; the owner has seen this at true pixel size and accepted it. [decided]
- The kernel's early boot log uses a font pre-rasterised at build time (OS design §5.6).
- No trademarked names or assets. The logo is Sumi's own drawing (§5.5).
- Everything sits on phase-4 primitives (channels, handles with rights, memory objects, kernel-stamped credentials) that are
  not designed yet. §9 states exactly what it needs from them.

## 4. Approaches considered

### 4.1 Overall tone
| | Option | Trade-off |
|---|---|---|
| A | Light grey everywhere, terminals included | Closest to Mac OS 9 / Windows 2000; a whole day in a light terminal, and terminal programs assume dark backgrounds. |
| B | Dark grey everywhere | Easy on the eyes, but reads as modern "dark mode", not the old systems the owner likes. |
| **C** | **Light grey windows, dark grey wherever text-mode work happens** (terminals, consoles, boot log) | How those systems actually worked; still one palette (one ink, diluted differently). |

**Picked: C** [decided]. "This is exactly the type of style I love."

### 4.2 Where the program menu and window list live
| | Option | Trade-off |
|---|---|---|
| **A** | **Bar at the bottom, one button per window** (Windows 95/2000 style) | Very discoverable; everything open is visible. |
| B | One menu bar at the top for the active program (Mac OS 9 style) | Quiet, but you cannot see what is open; menus far from their window. |
| C | Bar at the top with window buttons | Matched the console row, which was at the top at the time. |

**Picked: A** [decided]. The console status row moved to the bottom to match (§7.2). [decided]

### 4.3 How programs draw (the graphics interface)
| | Option | Trade-off |
|---|---|---|
| **A** | **Programs draw their own content into shared-memory buffers with a theme-driven widget library; the desktop composites and draws window frames** | Small, robust compositor; fastest under software rendering; terminals, browsers and games can draw anything. Every program carries the library and redraws on theme change. |
| B | Programs describe widgets; a central service draws everything | Perfect consistency, tiny programs; but every interaction goes over IPC, the service grows huge, and raw-pixel programs need A anyway. |
| C | Programs send drawing commands; the compositor renders them (BeOS / Plan 9 style) | Middle ground; the compositor does everyone's drawing and becomes the bottleneck. |

**Picked: A** [decided], with frames drawn by the desktop ("server-side decorations") [proposal] so every window looks the
same and a frozen program's window can still be moved and closed.

### 4.4 Typeface
Shown at true 1:1 pixels: pixel fonts (Terminus, Cozette) vs smooth fonts (JetBrains Mono, IBM Plex).
**Picked: smooth JetBrains Mono for the default theme**; fonts are part of the theme and configurable. [decided]

---

## 5. The style system

### 5.1 Principles [decided unless marked]
- **Ink and paper.** Shades of one warm-neutral grey. Text is dark ink on light paper in windows, light ink on dark
  ink-wash in terminals. Never `#000000` or `#FFFFFF`.
- **Structure you can see.** Raised edges (light top-left, dark bottom-right, 1 px each) for things you can press or
  move; sunken edges for things that hold content (text fields, terminal areas, lists, the clock box). Solid title bars.
  A 1-pixel dark outline around every window.
- **Exceptions of 23 December 2026:** Kokoro's marks use the seal colour, and the desktop slides when Kokoro opens. See the
  [assistant design](2026-12-23-assistant-design.md), §4.5. [decided]
- **One accent.** The vermilion **seal** marks only: the active window's title bar, the Sumi button, and the logo. It is
  never used for decoration, and never for errors (errors have their own red).
- **No motion.** No animations, fades or slides. The only things that move are the boot progress bar and the terminal cursor.
  [proposal: cursor blinks by default, off in settings]
- **Flat depth.** Windows cast a flat 3-px offset shadow (one translucent rectangle, cheap to draw), nothing blurred. [proposal]
- **Honest.** Progress shows real progress; status words say what happened.

### 5.2 Theme: roles and the default "Sumi" values

A theme is a named set of **roles**. Programs, the compositor, the consoles and the boot log draw with roles,
never with raw colours or font names. A program may still use its own colours for its own content (an image
viewer, a terminal program using 24-bit colour). [decided]

Default theme **Sumi** [proposal on exact values; the owner approved the look in the mockups]:

| Role | Value | Used for |
|---|---|---|
| `desk` | `#8F8E89` | desktop background, graphical boot background |
| `desk_text` | `#1F1F1E` | text drawn directly on the desk (hints under the login window) |
| `face` | `#C9C8C3` | window frames, bar, menus, buttons, console status row |
| `face_pressed` | `#BDBCB7` | pressed / toggled buttons (e.g. the active window's bar button) |
| `bevel_light` | `#E4E3DE` | top-left edge of raised things, bottom-right of sunken things |
| `bevel_shadow` | `#8C8B86` | bottom-right edge of raised things, top-left of sunken things |
| `outline` | `#5E5E5A` | 1-px outline around windows and menus, default-button ring |
| `shadow` | `#000000` at 12 % | flat window shadow, offset 3 px right and down |
| `title_active` / `title_active_text` | `#4A4A47` / `#ECEBE6` | active window's title bar |
| `title_inactive` / `title_inactive_text` | `#B3B2AD` / `#55554F` | other windows' title bars |
| `paper` | `#D8D7D2` | content areas: documents, lists, text fields |
| `ink` | `#262624` | text on `face` and `paper` |
| `ink_dim` | `#6B6A65` | secondary text, shortcuts in menus, disabled items |
| `selection` / `selection_text` | `#4A4A47` / `#ECEBE6` | selected list items, highlighted menu items |
| `seal` | `#B8432E` | the accent (see §5.1) |
| `ok` / `warn` / `error` (on light) | `#3F6B2E` / `#7A5A12` / `#A3352A` | status words in windows |
| `term_bg` | `#323332` | terminal background, consoles, boot log |
| `term_fg` | `#D3D2CD` | terminal default text |
| `term_cursor` | `#D3D2CD` | terminal cursor |
| `term_selection` | `#5A5B59` | selected text in terminals |

The **16 basic terminal colours** come from the theme (OS design §5.6, [decided]). Sumi values [proposal]:

| # | Name | Normal | # | Bright |
|---|---|---|---|---|
| 0 | black | `#1E1F1E` | 8 | `#85857F` (also the boot log's "dim") |
| 1 | red | `#E07A66` | 9 | `#F09A86` |
| 2 | green | `#9CBF84` | 10 | `#B6D69F` |
| 3 | yellow | `#D9B460` | 11 | `#EDCB7E` |
| 4 | blue | `#8FAACC` | 12 | `#AFC5E2` |
| 5 | magenta | `#C392B4` | 13 | `#D9AED0` |
| 6 | cyan | `#87BDB5` | 14 | `#A6D4CD` |
| 7 | white | `#D3D2CD` | 15 | `#ECEBE6` |

Theme rule, enforced by a test in the style crate [proposal]: every text role must reach a contrast ratio of at
least 4.5:1 against the background it is drawn on, except `title_inactive_text` (at least 3:1). The builder tunes
values that fail, keeping the look.

**Metrics** (part of the theme, in pixels) [proposal]: bevel 1; window outline 1; window frame (outline + face) 4;
title bar height 22; bar height 30; bar button height 22; menu item height 22; base spacing unit 4; terminal inner padding 8.

**Pointer cursors** are part of the theme: arrow, text beam, hand, resize (4 directions), move, wait, crosshair.
Drawn in `ink` with a 1-px `paper` outline. [proposal]

### 5.3 Fonts

A theme has two font roles, each a font file plus a pixel size [decided: fonts are themeable]:
- `font_mono`: terminals, consoles, boot log, code. Default **JetBrains Mono Regular, 14 px**. [decided]
- `font_ui`: titles, menus, buttons, labels. Default **IBM Plex Sans, 13 px**, SemiBold for title bars and the
  pressed bar button. [proposal: the owner picked the sample that paired JetBrains Mono with Plex Sans; JetBrains Mono
  everywhere is the alternative]

Both are OFL; their license texts ship next to the font files. Characters missing from a font (CJK, emoji) fall back to
a fallback font list in the theme; choosing those fonts is [builder] (OFL, e.g. the Noto families).

The kernel's boot log uses `font_mono` of the **default** theme, rasterised at build time (OS design §5.6). It cannot follow a
user's theme, because no user is logged in yet. [proposal]

### 5.4 Which theme is in force
- Before anyone logs in (boot, login screens, console login prompts): the **system theme** (default: Sumi). [proposal]
- After login: the user's chosen theme, for their desktop session and their console sessions. [proposal]
- Theme files live in the namespace (e.g. `/sys/themes/sumi.toml`, `~/.config/sumi/themes/…`); the format is [builder]
  (a small TOML file of roles, fonts and metrics). A theme service hands the active theme to programs (§9.8).

### 5.5 Logo [decided: generated in code, variant "B3"]
- The logo is an **ensō**: one brush stroke round a circle, with the vermilion **seal** square at its lower right, where a
  painter stamps. It is Sumi's own drawing, generated by code, and uses no one else's artwork.
- It is made by a **generator**, `2026-12-06-desktop-mockups/logo/enso.py` (Python, standard library only, deterministic).
  The stroke is many simulated bristles following one spine. It lands at the lower left with a blunt pressed head, travels
  clockwise about 330°, is heavy and full, starts running dry near the top, and ends in a frayed dry-brush tail. The approved
  parameters are the `LOGO` table in the script, seed 12. The owner chose this from generated variants ("B's weight with D's dry
  tail, drying early").
- **Large version** (`sumi-logo.svg` dark ink, `sumi-logo-light.svg` light ink, both with the seal): boot screen, login,
  About, anything 48 px and up.
- **Small pixel versions** at 16, 20, 24, 32 and 48 px (`sumi-logo-N.svg`, `sumi-logo-N-light.svg`). At these sizes the bristles
  turn to grey mush, so they use the same spine as a solid silhouette: slightly more open (300°), with the tail tapering away
  instead of fraying. Each pixel is snapped to four ink levels and the seal to whole pixels (2, 3, 3, 4, 6 px). Used for the
  Sumi button (16), the Sumi menu strip (20, light ink) and window or program icons (24–48).
- The generated pixel versions are the starting point. Individual pixels may be retouched by hand later, and a retouched file
  then replaces the generated one. [proposal]
- Dark ink (`#2A2A28`) on light backgrounds, light ink (`term_fg`) on dark ones; the seal is always `seal`.
- How the build uses it is [builder]: keep the generated SVGs and rasterise them at build time (the kernel's boot logo is a
  pre-rendered image, §6.2), or port the generator into `xtask`.

---

## 6. Boot

### 6.1 Two boot screens [decided]
- **Graphical boot**: shown when the desktop is enabled. Logo, the word SUMI, one small sunken progress bar.
- **Boot log**: shown when the desktop is off, when booted with the kernel option `sumi.boot=log` [proposal], when the user
  presses **Esc** during the graphical boot, or automatically when something fails that would stop the system from reaching
  a login. Warnings ("no network link", "no sound device") do not interrupt the graphical boot. [proposal]
- The log is always written to the serial port and kept, so it can be read after boot (a `bootlog` command or similar,
  [builder]).
- The kernel must know which screen to draw before any service runs, so the choice travels on the kernel command line
  (`sumi.boot=graphical|log`), written into the bootloader configuration from the desktop's start setting (§8.1). [proposal]

### 6.2 Graphical boot [decided look; mechanics proposal]
- Background `desk`. Centred: the **ensō** logo at 110 px (§5.5), the word **SUMI** in `font_ui` SemiBold with wide letter-spacing,
  and a 220×8 px sunken progress bar filled with `ink`. A dim hint "Esc shows the boot log" at the bottom.
- The progress bar moves **one step per item in the boot plan** (each service or driver the supervisor starts). It never moves
  on a timer. [decided: "honest"]
- The logo is a pre-rendered image built into the kernel (like the boot font), so it appears the moment the kernel takes the
  framebuffer. The display manager takes over drawing at the same position, so nothing jumps. [proposal]
- When the desktop is ready, the progress bar is replaced by the desktop login window; the logo stays in place (mockup 03).

### 6.3 Boot log [proposal, owner reacted positively]
An aligned table on `term_bg`, one event per line, in `font_mono`:

```
■ Sumi 0.1.0  x86_64 · 4 cpus · 512 MiB · qemu

  0.000  boot     Limine 11.2.1, UEFI, framebuffer 1920×1200
  0.003  mem      kernel heap 16 MiB                              ok
  0.009  cpu      cores 1 2 3 up                                  ok
  0.024  svc      /svc/ns       namespace service                 ok
  0.033  drv      /dev/net0     virtio-net                        no link
  0.041  drv      /dev/snd0     not found, skipped
  0.044  init     ready in 44 ms
```

- Columns: seconds since boot (dim, 3 decimals), the part of the system (`boot mem cpu irq time init svc drv …`), the message,
  and a status word at a fixed column only when there is one: `ok` in green (ANSI 2), warnings in yellow (ANSI 3), failures in
  red (ANSI 1). Everything else in `term_fg`; the time column in ANSI 8. ■ is the seal.
- No splash, no animation. It scrolls like Linux once it is longer than the screen.
- The kernel draws it until the console actor takes over (OS design §5.6); the console continues it in the same place and style.

### 6.4 Where boot ends [decided]
On the **desktop login** if the desktop is enabled and started; otherwise (desktop off, or it failed) on the **console 1 login**.

---

## 7. Text consoles (Ctrl+Alt+F1–F5)

### 7.1 Look [decided]
Full screen `term_bg`, text in `font_mono` and the theme's terminal colours, exactly like the desktop's terminal app
(both use the shared terminal-emulator crate, OS design §5.6).

### 7.2 Status row [decided: exists, at the bottom; content proposal]
The bottom row of every console is a one-cell-high row in `face` with `ink` text, the same strip the desktop's bar occupies,
so the strip never moves when switching between consoles and the desktop. Programs see a terminal one row shorter. Contents:

```
■ Sumi · sumi    1 [2] 3 4 5 │ 6 desktop                              jeff · Sat 6 Dec 14:03
```

- `■` seal, `Sumi`, the host name.
- Consoles 1–5, the current one drawn inverted (`term_bg` on `term_fg`), like the desktop's virtual-desktop switcher.
- `6 desktop`, or `6 —` when the desktop is disabled.
- At the right: the user logged in on this console (absent at the login prompt), date and time.

### 7.3 Login [proposal]
An ordinary Unix login under the status row: `Sumi 0.1.0 on sumi, console 1`, a blank line, `sumi login:`, `password:`
(no echo). After login: one dim line `last login Fri 5 Dec 22:14 on console 2`, then the shell. How accounts are stored is
the separate accounts discussion promised before phase 7.

### 7.4 Keys [decided]
- **Ctrl+Alt+F1–F6** and **Super+F1–F6** switch screens (F6 = desktop). Super+F-keys are the comfortable form; Ctrl+Alt
  stays for Linux muscle memory. Terminal programs never see either.
- Scrollback: Shift+PgUp / Shift+PgDn. [proposal]

---

## 8. The desktop (Ctrl+Alt+F6)

### 8.1 The desktop is an optional service [proposal, agreed in discussion]
- The desktop (compositor + session) is an ordinary supervised service with a setting: **start at boot** (default),
  **start on first Ctrl+Alt+F6**, or **off**.
- Consoles and login never depend on it. If the compositor crashes, its supervisor restarts it; the consoles do not notice.
  Programs lose their windows when the compositor restarts; reconnecting programs is [builder] / later.
- When it is not on screen (a console is active), it stops drawing entirely. The display manager tells it so.
- **Settings before the filesystem exists (phases 7–9).** *Superseded 2026-12-11: the owner moved the filesystem (phase 10,
  Kura) ahead of phases 8 and 9, so the desktop is built on real files and this stopgap is not needed; settings, the "last
  login" line and app state are designed on Kura. Kept for the record:* Until phase 10 the only storage is the read-only initial ramdisk.
  Until then, all settings (desktop start mode, theme, key bindings, number of desktops) come from a settings file that
  `cargo xtask` builds into the image from a host-side config, and the boot-screen choice goes onto the kernel command line.
  Changes made in the Settings app last until reboot. The "last login" line (§7.3) is left out until there is persistent
  storage. [proposal]

### 8.2 Desktop login [proposal, shown in mockup 03]
An ordinary small window ("Log in to sumi") on the empty `desk`, logo above it: User, Password (sunken fields), buttons
**Shut down…** and **Log in** (default button, ringed in `outline`). Hint on the desk: "Ctrl+Alt+F1–F5 for text consoles".
No wallpaper, no avatars, no clock-on-a-lock-screen. Logging out returns here. **Lock** (from the Sumi menu) shows the same window
with the user field fixed.

### 8.3 Layout [decided]
```
┌──────────────────────────────────────────────────────────────────────────────┐
│                                                                              │
│                         desk (`desk`), windows float here                    │
│                                                                              │
├──────────────────────────────────────────────────────────────────────────────┤
│[■ Sumi][1 2 3 4][▪ Terminal — ~/src/sumi][Files — /home/jeff]   [⚙ ◔][jeff · 14:02]│
└──────────────────────────────────────────────────────────────────────────────┘
```
The **bar** is one row at the bottom, left to right:
1. **Sumi button** (16-px logo + "Sumi", §5.5): opens the Sumi menu.
2. **Virtual desktops 1 2 3 4**, in a sunken box, directly right of the Sumi button. The current desktop is drawn inverted
   (`term_bg` on `term_fg`), matching the console list on the consoles; a desktop with windows on it has its number underlined.
   Click a number to go there.
3. **One button per window on the current desktop**, in the order they were opened; the active window's button is pressed in
   and its label SemiBold. Click: activate (or minimise, if it is already active). Right-click: Restore / Minimise / Maximise /
   Move to desktop ▸ / Close. Buttons shrink when space runs out (minimum width [builder], then they scroll).
4. **Tray** (right side, sunken box, like Windows): small icons from programs that asked for one (§9.3). Empty at first.
5. **Clock box** (sunken): user name, day, date, time.

### 8.4 Sumi menu [decided: layout C without submenus; contents proposal]
Opens upward from the Sumi button (mockup 07). A narrow dark strip (`term_bg`) runs down its left edge with the 20-px ensō (§5.5) and
**SUMI** written bottom-to-top. [decided] Contents:
```
┃  Terminal            Super+Enter     ← favourites: programs you pinned
┃  Files
┃  Notes
┃  ─────────────────────────────
┃  Launch…             Super+Space
┃  ─────────────────────────────
┃  Settings
┃  Devices
┃  ─────────────────────────────
┃  Lock
┃  Log out
┃  Shut down…
```
- **Favourites** at the top: programs the user pinned. Pin from the launcher or from Files (right-click → *Add to Sumi menu*);
  unpin by right-clicking the entry (→ *Remove from Sumi menu*). Default favourites: Terminal, Files, Notes. [proposal]
- **No "Programs ▸" or "Recent files ▸" submenus.** [decided] Starting programs is the launcher's job (§8.5); browsing all
  installed programs happens in Files, under `/applications`. [decided]
- **Settings** (§8.10) and **Devices** (§8.11) open their windows. [decided]

### 8.5 Launching programs [decided: Super+Space launcher like macOS; details proposal]
> **Changed on 2026-12-23:** the runner of the assistant, Kokoro, will replace this launcher, with one field for app names and
> questions ([assistant design](2026-12-23-assistant-design.md) §4.5). It comes with that design's round 3. Until then the launcher and
> Super+Space stay as described here.

- **Super+Space** opens the **launcher** (mockup 10), the menu entry is *Launch…*. **Super+Enter** opens a new terminal.
- Look: a small box near the top middle of the screen, no title bar, raised `face` with a 1-px `outline`; a sunken search field
  (16 px `font_ui`), a sunken result list below it (up to 8 rows, 30 px each, small icon + name + where it comes from), and a dim
  hint line (`↑↓ choose · Enter start · Shift+Enter start in a terminal · Esc close`).
- Typing filters **programs only**: installed programs (from their descriptions, §9.10) and executables on the user's `PATH`.
  Matching letters are drawn SemiBold; best match first; programs the user starts often rank higher. No files, no web results,
  no calculator. [decided: programs only; ranking proposal]
- **Enter** starts the highlighted program; **Shift+Enter** starts it inside a new terminal window (for command-line programs);
  **Esc** or clicking elsewhere closes it. Typing a whole command line (`vi notes.txt`) and pressing Enter runs it as typed. [proposal]
- Right-click a result → *Add to Sumi menu*. [proposal]
- Programs launched from the desktop (menu, launcher, the desktop terminal) receive a desktop handle so they can open windows (§9.2).

### 8.6 Windows [decided: free floating; proposal for details]
- Free-floating, overlapping windows. New windows open cascaded from the top-left of the work area, or centred over their parent
  for dialogs. [proposal]
- **Frame, drawn by the desktop:** 1-px `outline`, 3-px `face` border with bevels, a 22-px title bar (`title_active` with a seal
  square at the left when active, `title_inactive` otherwise) holding the title in `font_ui` SemiBold, and three raised buttons at
  the right: **minimise**, **maximise/restore**, **close**. [proposal]
- Drag the title bar to move; drag any edge or corner to resize; double-click the title bar to maximise/restore;
  **Super+drag** anywhere in a window moves it (old-Linux Alt+drag, moved to Super). [proposal]
- Windows move with their contents (not an outline). If that proves too slow in QEMU, an outline-drag setting is acceptable. [builder]
- **Not responding:** if a program does not answer the desktop's liveness check within 3 s of user input [proposal], its title gets
  "(not responding)" and the close button offers **End program**, which asks the process service to end it (permission checked there).
- Window placement policy (where new windows go, snapping, maximise) lives in one replaceable module of the compositor, so a
  **tiling mode** can later be added as a setting. [decided: later]

### 8.7 Virtual desktops [decided]
- **Four** by default; the number is configurable.
- The bar shows only the current desktop's windows. A window lives on exactly one desktop (sticky "on all desktops" windows are later).

### 8.8 Keys: Super is Sumi's main key [decided]
Super (the Windows key; ⌘ on a Mac keyboard under QEMU) is the key for both the system **and** program shortcuts, like ⌘ on macOS.
Ctrl stays free for terminal programs (Ctrl+C still interrupts). **All bindings are configurable.** [decided]

| Keys | Action | Status |
|---|---|---|
| Super+Shift+← / → | previous / next virtual desktop | decided |
| Super+1–4 | go to desktop 1–4 | proposal |
| Super+Shift+1–4 | send the active window to desktop 1–4 | proposal |
| Super+← / → | snap active window to left / right half | proposal |
| Super+↑ / ↓ | maximise / restore | proposal |
| Super+Tab (hold Super, Tab again to move) | switch windows: a plain list, most recently used first, windows from all desktops with the desktop number at the right; picking one on another desktop goes there | proposal |
| Super+Space | launcher (§8.5); later Kokoro's runner ([assistant design](2026-12-23-assistant-design.md) §4.5) | decided |
| Super+Enter | new terminal | proposal |
| Super+F1–F6, Ctrl+Alt+F1–F6 | consoles / desktop | decided |
| Super+C / V / X / Z / A | copy, paste, cut, undo, select all (in every program, terminal included) | decided (program shortcuts on Super) |
| Super+S / O / N / W / Q | save, open, new window, close window, quit program | proposal (macOS convention) |
| Super+= / Super+− / Super+0 | bigger / smaller / reset font size | proposal |

Ported programs that expect Ctrl shortcuts (the browser, editors) are taught Super, or Sumi's compatibility layer translates
for them; decided when porting (phase 14–15).

### 8.9 Terminal app v1 [decided: basic first, tabs later]
- One shell per window, title "Terminal — <current directory>" (from the shell, via the usual title escape sequence).
- Uses the shared terminal-emulator crate; draws its own cell grid with `font_mono` and the theme's terminal colours inside a
  sunken `term_bg` area with 8-px padding.
- Mouse selection; Super+C / Super+V copy and paste; Super+= / − / 0 font size; scrollback with the mouse wheel and Shift+PgUp/PgDn;
  Super+N new window.
- Internally, "one session" (pty + emulator state) is separate from "the window", so a later version can hold several sessions
  as tabs in one window. [proposal]

### 8.10 Settings [decided: one window, these pages; contents proposal]
One window (mockup 11): a sunken category list on the left (190 px), the selected page on the right, and **OK / Cancel / Apply**
at the bottom right. Changes take effect on Apply or OK; Cancel discards them. [decided: layout A; apply model proposal]
Window title: "Settings — <page>". Pages are built from `sumi-ui` group boxes (a 1-px etched frame with a label in its top edge).

| Page | Contents | Needs admin |
|---|---|---|
| Appearance | Theme list with colour swatches and a live preview (Sumi, Sumi Light, Sumi Dark); *Edit theme…*, *Duplicate*; terminal and window font with size; blinking terminal cursor | no |
| Desktop | Number of virtual desktops; Sumi menu favourites (add, remove, reorder) | no |
| Keyboard | Layout; every key binding (system and program shortcuts, §8.8), editable, with "reset to default" | no |
| Mouse | Pointer speed, double-click time, left-handed buttons, scroll direction | no |
| Display | Resolution (and later scale, monitors) | yes |
| Date & time | Date, time, time zone, 24-hour clock | yes |
| Users & groups | Users (add, remove, change password), groups and their members, in particular the `admin` group (§8.12) | yes |
| Startup | Desktop start mode (at boot / on first Ctrl+Alt+F6 / off, §8.1); graphical boot or boot log (§6.1) | yes |
| Devices ↗ | Opens the Devices window (§8.11) | — |
| About | Sumi version, machine, CPUs, memory, uptime | no |

[decided: these pages are complete for now] Network and Sound pages arrive with networking and sound drivers.
Pages that need admin show "admin" next to their name in the list; pressing Apply on them goes through the system's
admin prompt (§8.12). Theme "Sumi Light" (light grey terminals) and "Sumi Dark" (dark grey windows) are the two rejected
tones of §4.1, kept as alternatives [proposal]. Until the filesystem exists, changes last until reboot (§8.1).

### 8.11 Devices [decided: see which drivers run, restart crashed ones; layout proposal]
One window (mockup 12) for **drivers**: what runs, how healthy it is, and restarting it. [decided]
- **Table**, grouped by kind (Input, Storage, Network, Display, Sound, Other). Columns: device (human name), path (`/dev/kbd0`),
  driver program, state, restarts since boot, running since.
- **States**: *running* (`ok`), *running* with a warning such as "no link" (`warn`), *restarting*, *failed* (`error`, SemiBold):
  the driver's supervisor gave up because it kept crashing. Restart policy default: at most **5 restarts within 60 s**, then give
  up [proposal; the supervisor's policy is phase 6's, this window only shows it].
- **Toolbar**: *Restart driver* (works on failed and running drivers; resets the supervisor's crash count), *Stop*, *Show log*.
  Summary at the right: "7 drivers · 6 running · 1 failed".
- **Details panel** for the selected driver: driver program path, its supervisor, the restart policy, the last crash (reason and
  where, as the supervisor recorded it), and the driver's last log lines on `term_bg`.
- **Live**: the window subscribes to the supervisors; crashes and restarts appear immediately.
- **Tray warning**: when a driver fails, the session shows a warning icon in the tray with a short message ("A driver stopped: HD Audio");
  clicking it opens Devices with that driver selected. The icon goes away when no driver is failed. [proposal]
- **Admin**: restarting or stopping a driver affects every user, so it needs admin (§8.12). Users not in `admin` see the buttons
  greyed out and "Requires an administrator" in the details panel. [proposal]
- **Later**: services (`/svc/…`) live in the same supervisor tree; a *Services* view with the same table can be added. [proposal]

### 8.12 Administrators: what the desktop needs from accounts [decided requirements; full design later]
The full accounts and privileges design is its own discussion (promised before phase 7, overlapping the security talk before
phase 4). The desktop relies on these requirements:
- **A1.** There is a **root** account and there are **groups**. Members of one group (named `admin` here) may perform system-wide
  actions, like `sudo` on Unix. [decided]
- **A2.** Programs can **query** users, groups and membership ("is jeff in `admin`?") through a system service, so Devices knows
  whether to offer *Restart driver* and Settings can show Users & groups. [decided]
- **A3.** The **password prompt for admin actions is drawn by the system, never by the program asking.** A program asks a system
  service for one specific privileged action ("restart driver `/dev/snd0`"); that service shows its own dialog (always the same look,
  title "Administrator permission", naming the program and the action; mockup 13), checks the password and the `admin` group, and on success
  hands the program **only the capability for that action**, not general root. The program never sees the password. [proposal]
- **A4.** Command-line `sudo` in a terminal follows the same rules (group `admin`, password, a narrow grant) and asks in the terminal. [proposal]

### 8.13 Files [decided: Explorer-like for everyone, a power tool underneath; details proposal]
The owner's aim: as easy as the Windows Explorer for someone who just wants their files, and secretly a power tool, the way typing
`cmd` in Explorer's address bar opens a prompt there. Every feature below was approved as a set; the details are proposals.

**What everyone sees** (mockup 14):
- One window: menu bar (File, Edit, View, Go, Tools, Help); a toolbar with Back, Forward, Up, New folder, Copy, Paste, Delete and the
  view choice, and a **Filter** box on the right; an **Address** bar with Go; a sidebar; the file list; a status bar (items, selection,
  free space).
- The **sidebar** has *Places* (Home, Documents, Downloads, Pictures, Programs = `/applications`, Trash), a **folder tree** with `+`/`–` boxes,
  and *This computer* (disks and removable drives).
- **Details** is the default view (Name, Size, Type, Modified); Icons and List are under View. Extra columns can be switched on:
  Owner, Group, Mode, Created, Integrity.
- **Right-click**: Open, Open with ▸, Open a shell here, Cut, Copy, Copy to other pane (when two panes are open), Copy path, Rename (F2),
  Delete, Actions ▸, Properties. For programs in `/applications` also *Add to Sumi menu* (§8.4).
- **Delete** moves to Trash; Shift+Delete deletes for good after asking. File operations can be **undone** (Super+Z): a copy, move,
  rename or move to Trash.
- Typing in the **Filter** box narrows the list as you type; it takes plain text or a pattern (`*.rs`). Typing while the list has focus
  jumps to the first matching name, as in Explorer.
- Hidden files (names starting with `.`) are shown with View ▸ Hidden files.

**The address bar is also a command line** (mockup 15):
- If the text is a path that exists (absolute, `~/…`, or relative to the current folder), Enter goes there (a file opens). Paths
  complete as you type.
- **Anything else runs as a command in the current folder.** `sh` opens the **shell pane**; any other command runs in that pane.
  Shift+Enter opens a separate terminal window in this folder instead. A leading `>` forces "run as a command" when a file of the same
  name exists here.
- While typing, a drop-down offers the two `sh` choices, then programs whose names match, with their keys.

**The shell pane** (mockup 15): a terminal docked at the bottom of the Files window, Super+J shows and hides it.
- It is **linked** to the file list: `cd` in the shell moves the list, and clicking a folder moves the shell (only when the shell is
  waiting at its prompt; while a command runs, the list moves and the shell follows at its next prompt).
- The shell always has **`$sel`** set to the selected files (as separate words), so `wc -l $sel` or `git add $sel` act on the selection.
- Needs from our shell (§5.9 of the OS design): a **host channel** a hosting program can pass at spawn, through which the shell reports
  its working directory after each command, and accepts "change directory" and "set variable" requests while it waits at the prompt.
  The terminal app (§8.9) uses the same channel for its window title. [proposal]

**Two panes** (mockup 17): Super+\ splits the list into two panes side by side, for copying between folders. Tab switches pane,
F5 copies the selection to the other pane, F6 moves it. Each pane has its own path strip; the address bar and sidebar follow the
focused pane.

**Actions**: every program in `~/.config/sumi/files/actions/` (and system-wide in `/sys/files/actions/`) appears under right-click ▸
Actions, named after the file. It is started in the current folder with the selected paths as arguments. If it fails, its output is
shown. *Open the actions folder* is the last entry. (Mockup 17 shows three examples a user might have added.)

**File operations run in the background** (mockup 17):
- Copies, moves and deletes go to a per-user **file-operations service**, not to the Files window, so closing Files does not stop them.
  A small *File operations* window shows the queue with progress, Pause and Cancel.
- A clash (the name exists at the destination) is asked **once per job**: Replace, Keep both, Skip, with "for all remaining".
- Copies within one disk are **instant**: the copy-on-write filesystem shares the blocks instead of copying them. Moves within a disk
  are renames.

**Renaming many files**: F2 with several files selected opens a rename window: a pattern (`{name}`, `{n}`, `{ext}`, dates) or
find-and-replace (plain or regular expression), with a live preview of old → new names. It refuses to run while two files would get the
same name.

**Properties** (mockup 16) has four tabs:
- *General*: type, size, place, dates, "Opens with".
- *Permissions*: owner, group and mode in plain words ("jeff can read and write; everyone else can read"), with `rw-r--r--` next to it.
  Changing your own files works directly; changing anyone else's asks through the administrator prompt (§8.12, A3).
- *Versions*: **earlier versions** of the file or folder, taken from the filesystem's snapshots (OS design §5.7): Open, Compare with now,
  Restore… . Which snapshots exist (hourly, daily, weekly, before a system update) is set by the system, not by Files.
- *Integrity*: whether the file's blocks matched their checksums when last read or scrubbed, and when.

**The whole namespace**: View ▸ System folders shows the whole tree, with `/applications`, `/dev`, `/svc` and `/sys` dimmed (mockup 15).
Entries that are **services or devices** rather than files get their own icon; opening one shows a small page with its name, state and
supervisor, and for drivers a link to Devices (§8.11). Files never reads or writes a service as if it were a file.

**Other programs can drive Files**: Files registers a small interface in the user's session (open a folder, select or reveal paths).
`open <path>` in any shell opens a path with its program, so `open .` opens Files there; other programs offer "Show in Files".

**Keys** (all configurable, §8.8): Super+L address bar, Super+F filter, Super+J shell pane, Super+\ two panes, Super+[ / Super+]
back and forward, Super+↑ up, Super+. hidden files, Super+Z undo, Super+C / X / V copy, cut, paste, F2 rename, F5 / F6 copy / move to the
other pane, Delete to Trash.

**Later**: tabs (as for the terminal, §8.9); content search.

---

## 9. The graphics programming interface

This will be a public contract: other people's programs will be written against it. **This section is a sketch.** The owner
decided that the real interface is designed once the OS underneath exists (phases 4–6: IPC, handles, memory objects, userspace,
services), so it can be built on how those actually work. [decided] It is redesigned with the owner before phase 8 (OS design §7).

What this section fixes now are the **requirements** the interface must meet, whatever it ends up looking like [decided, from the
owner's requirements]:
- R1. Programs draw their own content into shared memory; the desktop composites and draws window frames (§4.3 A).
- R2. Programs create windows (and more than one) through the interface; a program can also have no regular window at all.
- R3. Surface kinds beyond normal windows: windows without a bar button, dialogs, popups/menus, overlays drawn on top of all windows
  (xsnow), drawings on the desk, panels that reserve an edge (the bar), tray icons.
- R4. Permitted programs can query the desktop (outputs, work area, desktops, windows with their geometry, stacking, title) and
  subscribe to changes, enough to draw on top of other windows (xsnow).
- R5. Every window is tied to its owning process by the kernel, not by what the program says; a tool can pick a window and get its
  process id (xkill).
- R6. Nothing is allowed by default: each of these abilities is a capability given to a program (a desktop connection with
  those rights, §9.2).
- R7. The bar, tray, launcher and window switcher are built on the same public interface as everyone else.

Everything from §9.1 on shows one way to meet R1–R7, so the later design starts from something concrete; the requests, events and
names in it are illustrative, not final.

### 9.1 Actors
```
 programs ──(desktop connection: channel)──► desktop service (compositor)
    │                                          │ owns screen buffers, surfaces, stacking, focus, input routing,
    │                                          │ window frames, virtual desktops, placement policy
    ├──(theme connection)──► theme service     │
    ├──(clipboard connection)──► clipboard     │◄── display manager (hands the screen to console or desktop)
    └──(process service, for "end program")    │◄── input drivers (keyboard, mouse) via display manager
 bar, tray host, launcher, Super+Tab list, xkill-like tools: ordinary programs using the same interface
```
- The **desktop service** is one actor per seat (one screen + keyboard + mouse). It runs with system credentials and serves the
  logged-in user's session. [proposal]
- The **bar** (with tray host and clock), the **launcher** and the **Super+Tab list** are separate ordinary programs started by the
  session. They use only the public interface, with extra rights (§9.2). If the interface can build the bar, it can build
  anything. [proposal, agreed]

### 9.2 Getting a connection, and rights
A program can only talk to the desktop if it holds a **desktop handle** (a channel endpoint to `/svc/desktop`). There is no
ambient way in: a program without the handle cannot open windows. That is how a program "is a windowed program": it was started
with a desktop handle. [proposal]

- Programs started from the desktop (Sumi menu, launcher, the desktop's terminal and its child processes) get a handle with the
  `CREATE` right in their namespace / start-up handles. Programs started on a text console get none by default [proposal];
  whether a console session may reach the desktop session of the same user is an open question (§12).
- The rights below are **kept by the desktop service, not the kernel** [proposal]: each grant is its own connection (channel), and the
  desktop records which rights that connection has. Passing on fewer rights means asking the desktop for a new, narrower connection
  and handing that over. The kernel only needs its generic handle rights (transfer, read, write). Confirm in the security talk
  before phase 4.

| Right | Allows | Typical holder |
|---|---|---|
| `CREATE` | create and drive its own surfaces of the kinds normal windows, helper windows, dialogs, popups | every graphical program |
| `OVERLAY` | create overlay and desktop-layer surfaces | xsnow-like programs, desktop clocks |
| `TRAY` | create a tray icon | programs that want a tray icon |
| `PANEL` | create panel surfaces that reserve a screen edge | the bar |
| `OBSERVE` | list outputs, desktops and windows (with title and owner); subscribe to changes; `window_at`; `pick_window` | the bar, Super+Tab, xsnow, xkill |
| `MANAGE` | activate, minimise, restore, move, resize, close (politely) other programs' windows; switch desktops | the bar, Super+Tab |
| `HOTKEY` | register global key bindings | the session's launcher |
| `CAPTURE` | read pixels of the screen or of other windows (screenshots, recording) | screenshot tool, on explicit user action |
| `INJECT` | send synthetic keyboard and mouse input | automation tools only |

Which programs get `OVERLAY`, `TRAY`, `OBSERVE` by default is part of the userspace security discussion promised before phase 4.
Working assumption [proposal]: programs the user launches in their own session get `CREATE | OVERLAY | TRAY | OBSERVE`;
`MANAGE`, `HOTKEY`, `CAPTURE`, `INJECT` are given only to named session programs and to tools the user explicitly grants.
`OBSERVE` never exposes pixels: only geometry, titles and owners.

### 9.3 Surfaces and their kinds
A **surface** is a rectangle a program shows on screen. Each surface has its own channel (created by the desktop and handed to the
program), so events for different surfaces never mix and a surface can be handed to another process. A program may have any number
of surfaces.

| Kind | Frame | In bar | Gets keyboard | Stacking | Notes |
|---|---|---|---|---|---|
| `window` | yes (desktop-drawn) | yes | yes | normal | title, app id, min/max size, resizable |
| `helper` | yes, smaller title bar [proposal] | no | yes | above its parent | tool palettes, inspectors; has a parent |
| `dialog` | yes | no (parent's button shows it) | yes | above parent | optional `modal`: blocks input to parent |
| `popup` | no | no | yes while open | above everything except overlays | menus, right-click menus, tooltips, completion lists; positioned relative to an anchor rectangle on the parent; closed by the desktop when the user clicks outside |
| `overlay` | no | no | never | above all windows and popups | click-through by default; may declare an input region; per output; may use alpha |
| `desk_layer` | no | no | no (mouse only, if input region set) | below all windows | drawings on the desk itself |
| `panel` | no | no | only when clicked | above windows | reserves an edge (bottom/top/left/right) and thickness; shrinks the work area |
| `tray_icon` | no | no (lives in the tray) | no | inside the bar | icon image (16×16 px at scale 1), tooltip text, click / right-click events; the program shows its own popup as a menu |

"No window at all" is valid: a program can have only a tray icon, only an overlay, or nothing but a desktop connection it uses to
observe. [decided requirement]

`fullscreen` is a state of a `window` (no frame, covers the bar), requested by the program and granted by the desktop. [proposal]

### 9.4 Drawing: buffers, commits, frames
[shape proposal; transport open: phase 4]

1. The program creates a **memory object** (kernel), maps it, and registers it with a surface as a **buffer**: width, height,
   stride, pixel format. Formats: `XRGB8888` (opaque, the default for windows) and `ARGB8888` premultiplied alpha (needed by
   overlays, popups with shadows [builder], tray icons). The desktop maps buffers **read-only**.
2. The program draws into a buffer it is not currently showing, then sends **commit(buffer, damaged rectangles)**.
3. The desktop composites the changed area on its next frame and sends **released(buffer)** for the buffer it no longer reads,
   so programs double-buffer without copying.
4. The desktop sends **frame_done(time)** after the frame that showed the commit. Programs that animate (terminal cursor,
   progress bars, xsnow) draw their next frame on `frame_done`, never faster. Hidden surfaces (other desktop, minimised, console
   active) get no `frame_done` and should not draw.

Phase-4 needs: a program must not be able to change a buffer's size or unmap it underneath the desktop while the desktop reads it
(e.g. the desktop holds its own mapping, and shrinking a memory object is not allowed while it is mapped elsewhere); and the
desktop must survive a program writing to a buffer while it is being composited (torn content is acceptable, crashes are not).

### 9.5 Size and state negotiation [proposal]
- The desktop is in charge of a window's size and state. It sends **configure(width, height, state, activated, scale)**, where
  `state` is one of normal, maximised, snapped-left, snapped-right, fullscreen, minimised.
- The program answers by committing a buffer of that size. Until it does, the desktop shows the old contents (clipped or padded
  with `face`). A program that never answers is handled by the liveness check (§9.7).
- Programs state wishes: `set_min_size`, `set_max_size`, `set_resizable`, `request_state(maximised | fullscreen | normal | minimised)`,
  `set_title`, `set_app_id`, `set_icon`. The desktop may refuse; it always answers with a `configure`.
- `scale` is always 1 in phases 8–9 but is in the protocol from day one, so HiDPI does not need a new interface.

### 9.6 Input [proposal]
Events arrive on the surface's channel:
- **Keyboard** (only to the surface with keyboard focus): `key(code, pressed | released | repeat, modifiers, text)`, where `code`
  is a layout-independent Sumi key code and `text` is the UTF-8 the key produced under the user's layout (empty for e.g. arrows).
  Modifiers: Shift, Ctrl, Alt, Super, Caps Lock, Num Lock.
- **System keys** (§8.8 system shortcuts, Ctrl+Alt+F-keys, Super+F-keys) are consumed by the desktop / display manager and never
  reach programs. Program shortcuts with Super (Super+C …) reach the focused program as ordinary key events.
- **Pointer**: `pointer_enter(x, y)`, `pointer_motion(x, y)`, `pointer_leave`, `button(which, pressed)`, `scroll(dx, dy, discrete)`,
  in surface-local pixels. While a button is held, motion keeps going to the surface where it was pressed (implicit grab).
- `focus(in | out)`, `close_requested`, `theme_changed(theme)`, `configure(…)` (§9.5), `frame_done(…)` (§9.4), `ping(n)` (§9.7).
- Programs set their pointer cursor with `set_cursor(named)` (theme cursors, §5.2) or `set_cursor_image(buffer, hotspot)`.
- No program can read keys meant for another surface, and no program receives input without the desktop routing it there.
  Global key bindings need `HOTKEY`; synthetic input needs `INJECT`.

### 9.7 Owners, liveness and ending programs [decided requirement; mechanics proposal]
- Every surface has an **owner**: the process id and user id from the kernel's credential stamp on the messages that drive it.
  The program never reports these; it cannot lie about them or forget them. A surface's channel end can be **moved** to
  another process but never **copied**, so exactly one process holds it at any time and the stamp is unambiguous; after a move
  the owner is the new holder. [proposal]
  **Phase-4 requirement: the kernel's message stamp must include the sending process id**, not only user and group ids.
- When a process exits or crashes, the kernel closes its channels; the desktop sees the closed channel and removes its surfaces at
  once [open: phase 4 needs "peer closed" notification].
- **Liveness:** the desktop sends `ping(n)` after delivering user input; the program's library answers `pong(n)` from its event loop.
  No answer within 3 s → "(not responding)" in the title and **End program** in the close button's place.
- **Ending a program** is never done by the desktop. A tool (End program, an xkill-like tool) gets the owner pid from the desktop
  and asks the **process service** to end that process; the process service decides using its own rules (same user, or admin).

### 9.8 Observing and managing the desktop (`OBSERVE`, `MANAGE`) [proposal]
Requests on the desktop connection:
- `outputs()` → each output's size, position, scale.
- `work_area()` → the area not reserved by panels (per output).
- `desktops()` → count, current, names.
- `windows()` → for every surface of kind `window`, `helper`, `dialog`: `window_id` (u64, never reused in a session), kind, title,
  app id, owner pid, owner uid, rectangle (frame included, plus the client rectangle), desktop number, state, stacking position,
  whether active.
- `window_at(x, y)` → the topmost such window at a point.
- `pick_window()` → the desktop shows a crosshair cursor; the user's next click returns that window's info, Esc returns `cancelled`.
  (xkill.)
- `subscribe(topics)` → events `window_added`, `window_removed`, `window_changed(fields)` (title, rectangle, state, stacking, desktop),
  `active_changed`, `desktop_changed`, `work_area_changed`, `outputs_changed`. (xsnow subscribes to window rectangles so snow lands
  on the title bars.)

With `MANAGE`: `activate(id)`, `minimise(id)`, `restore(id)`, `maximise(id)`, `move_to_desktop(id, n)`, `set_rect(id, rect)`,
`close(id)` (sends `close_requested` to the owner; it is a polite request), `switch_desktop(n)`.

### 9.9 Theme, fonts and clipboard services [proposal]
- **Theme service** (`/svc/theme`): `current()` returns the active theme (roles, metrics, cursor set, font file handles) as a
  read-only memory object; `subscribe()` delivers `theme_changed`. The desktop also forwards `theme_changed` to every surface.
- **Fonts** are files in the namespace (`/sys/fonts/…`); the theme refers to them; the widget library loads them with `fontdue`.
- **Clipboard service** (`/svc/clipboard`), one per user session: `offer(types, source)` where the source channel delivers data on
  request; `read(type)` returns data (in a memory object for large data). Super+C / Super+V in programs and the terminal use it.
  The console sessions of the same user may share it [builder]. A "primary selection" (middle-click paste) is later.

### 9.10 Program descriptions [proposal]
Installed graphical programs have a small description file (e.g. `/applications/<name>/app.toml`): name, executable, icon, category,
`windowed = true`, optional `tray_only = true`, the desktop rights it asks for. The launcher and Files (`/applications`) read these. The launcher grants
`CREATE` plus whatever the description asks for and the user's policy allows. Format [builder].

### 9.11 The widget library: `sumi-ui` [proposal]
A Rust library every graphical program links (§4.3 A). It turns the raw interface into something pleasant:
- **Connection and event loop**: one thread-friendly event loop per program; answers `ping`, handles `configure`, double-buffers,
  draws on `frame_done`.
- **Drawing** via a small software rasteriser crate, `sumi-gfx` (fills, 1-px lines, bevels, images, clipping, text through `fontdue`
  with a glyph cache). The compositor uses the same crate to draw window frames, so frames and widgets match pixel for pixel.
- **Widgets v1**, all drawn from theme roles: label, button (with default-button ring), checkbox, radio button, text field,
  multi-line text, list, tree, table, scrollbar, menu bar (inside the window, under the title bar), menu, right-click menu, tabs,
  progress bar, splitter, status bar, and standard dialogs (message box, open/save file).
- **Layout**: rows, columns, grids with spacing from the theme's metrics. Retained widget tree; whether the program-facing API is
  retained or immediate-mode is [builder], as long as programs never pick colours or fonts by name for standard widgets.
- **Theme changes**: the library re-reads roles and redraws; programs do nothing.
- Raw-pixel programs (the terminal's grid, an image viewer, games, a ported browser engine) draw into their buffer directly and still
  use `sumi-ui` for menus and dialogs.

### 9.12 Room left for later
The protocol has, from day one: an output list and per-surface scale (multi-monitor, HiDPI); surface kinds as an open enum (new kinds
later); per-message version numbers (`[builder]`: how versions are negotiated). Not designed yet: drag-and-drop, input methods,
accessibility tree, notifications, "on all desktops" windows, reconnecting programs after a compositor restart.

### 9.13 Example flows
**A normal program opens a window**
```
program: create_surface(kind=window, title="Notes", app_id="notes", size=600×400)  → surface channel
desktop: configure(600×400, normal, activated, scale 1)
program: create memory object, register buffer #1 (600×400 XRGB), draw, commit(#1, [whole])
desktop: composites on next frame → frame_done(t); later released(#0) …
```
**xsnow** (holds `OVERLAY | OBSERVE`)
```
xsnow: outputs() → 1920×1200;  create_surface(kind=overlay, output 0, input_region=none, format ARGB)
xsnow: windows() and subscribe(window_changed, window_added, window_removed, desktop_changed)
loop on frame_done: move flakes, pile them on the top edges of window rectangles, commit damaged areas
```
**xkill** (holds `OBSERVE`)
```
xkill: pick_window()   → user clicks the frozen window → {window_id 42, title "Notes", owner pid 311, uid 1000}
xkill: process service: end(pid 311)   → allowed (same user) → process exits → kernel closes its channels
desktop: sees channels closed → removes window 42 → window_removed(42) to subscribers (the bar drops the button)
```
**A tray-only program** (holds `TRAY`)
```
program: create_surface(kind=tray_icon, icon=16×16 ARGB buffer, tooltip="Battery 82 %")
user right-clicks the icon → button event on the tray surface → program: create_surface(kind=popup, anchor=icon rect)  (its menu)
```

---

## 10. Effects on other phases

- **Now (any time):** the placeholder values in `sumi-style` can be replaced by the Sumi theme values of §5.2 (palette, 16 ANSI
  colours, metrics). The kernel boot log adopts the aligned-table format of §6.3. Done on the foundations branch by whoever owns
  it, not by this design session. [proposal]
- **Phase 4 (IPC, handles, memory objects, credential stamping):** to make R1–R7 possible, must provide
  1. the **sending process id** in the kernel's message stamp (§9.7);
  2. channel ends that can be **moved but not copied** between processes (§9.7); desktop rights themselves are kept by the
     desktop service (§9.2), so the kernel needs only its generic handle rights;
  3. **peer-closed notification** on channels (§9.7);
  4. memory objects that can be mapped read-only by a second process, cannot be shrunk while mapped elsewhere, and tolerate
     concurrent writes without harming the reader (§9.4);
  5. room for messages carrying several handles (a surface channel plus buffer handles).
- **Phase 6 (drivers):** keyboard and mouse drivers deliver raw events to the display manager; key codes become Sumi key codes there.
- **Phase 7 (consoles):** the bottom status row (§7.2), the login (§7.3), Super+F-keys (§7.4), the theme's terminal colours and font.
  The accounts-model discussion promised before phase 7 is still to come.
- **Phase 8 (desktop):** display manager, desktop service with frames, bar, virtual desktops, login, graphical boot hand-over,
  Super+Tab, the launcher, and the first part of the graphics interface (designed for real before phase 8, meeting R1–R7): normal windows,
  dialogs, popups, panels, **plus the observe/manage abilities and the minimal `sumi-ui` widgets (button, text field, list, menu)
  that the bar, the launcher, Super+Tab and the login window need**. These are built on the public interface from the start, as R7 requires,
  rather than as temporary pieces inside the compositor. [proposal]
- **Phase 9:** the rest of R1–R7 (helper windows, overlays, desk drawings, tray icons), the full `sumi-ui`, the
  terminal app, Files (§8.13), Notes, Settings (§8.10) and Devices (§8.11).
- **Shell (OS design §5.9):** the host channel of §8.13 (reports the working directory; accepts change-directory and set-variable
  requests at the prompt), used by the Files shell pane and the terminal title.
- **Phase 10 (filesystem; built before phases 8 and 9 since 2026-12-11):** snapshots and checksums give Files its *Versions* and *Integrity* tabs and instant same-disk copies;
  until then those tabs are absent and copies are real copies.

## 11. Decisions log
| Topic | Decision | By |
|---|---|---|
| Overall tone | Light grey windows, dark grey text-mode (option C) | owner |
| Colours | from themes; default theme "Sumi"; no pure black/white | owner |
| Graphical boot | ensō logo + SUMI + honest progress bar; log on Esc/failure/desktop off | owner (logo, both screens), designer (rules) |
| Landing after boot | desktop login if available, else console 1 | owner |
| Desktop service | optional; consoles never depend on it | designer, accepted |
| Bar | bottom; Sumi button, desktops 1–4 next to it, window buttons, tray right, clock | owner |
| Console status row | bottom, same strip as the bar | owner |
| Windows | free floating; tiling later as a setting | owner |
| Virtual desktops | yes, 4 by default | owner |
| Main key | Super, for system and program shortcuts; all bindings configurable | owner |
| Fonts | themeable; default JetBrains Mono (smooth) for terminals | owner; Plex Sans for UI: designer |
| Terminal | basic first (one shell per window), tabs later | owner |
| Graphics interface | programs draw their own content; desktop composites and draws frames | owner (A), designer (frames) |
| Window ↔ process | owner from the kernel stamp, unforgeable; used by xkill-like tools | owner (requirement), designer (mechanism) |
| Surface kinds, rights, observe/manage | requirements R1–R7 fixed; the interface itself is a sketch (§9.1–9.13) | owner (requirements), designer (sketch) |
| When the graphics interface is designed for real | after phases 4–6 exist, before phase 8 | owner |
| Desktop rights | kept by the desktop per connection; kernel needs only generic handle rights | designer |
| Surface ownership | channel ends move but are never copied; owner = holder, from the kernel stamp | designer |
| Phase 8 scope | includes observe/manage and minimal widgets so the bar etc. meet R7 from the start | designer |
| Settings before phase 10 | built into the image by xtask; boot-screen choice on the kernel command line; changes last until reboot | designer (superseded 2026-12-11: Kura comes first, owner) |
| Sumi menu | variant C: dark SUMI strip; favourites, Launch…, Settings, Devices, Lock / Log out / Shut down; no Programs or Recent files | owner |
| Starting programs | Super+Space launcher like macOS, programs only; all programs browsable in Files under `/applications`. Kokoro's runner will replace the launcher (2026-12-23, [assistant design](2026-12-23-assistant-design.md) §4.5) | owner |
| Settings | one window, categories left, OK / Cancel / Apply; ten pages of §8.10 | owner (layout, pages), designer (details) |
| Devices | drivers with state and restarts; restart crashed ones; tray warning on failure | owner (purpose), designer (layout) |
| Administrators | root, groups, an `admin` group, queryable; system-drawn admin prompt granting one action | owner (A1, A2), designer (A3, A4) |
| Logo | ensō generated in code (variant B3: heavy, dries early, frayed tail) with the seal; pixel versions for 16–48 px | owner (choice), designer (generator, small versions) |
| Files | Explorer-like for everyone, power tool underneath: address bar runs commands (`sh` opens a linked shell pane with `$sel`), two panes, actions folder, background file operations, bulk rename, versions from snapshots, services shown in the tree | owner (aim, approved the set), designer (details) |

## 12. Open questions (owner decisions, later)
- The accounts and privileges design (root, groups, `admin`, how the admin prompt hands out narrow capabilities): §8.12 gives the requirements.
- The graphics interface itself (§9 is a sketch): designed with the owner before phase 8, on top of what phases 4–6 built.
- Default rights for programs (`OVERLAY`, `TRAY`, `OBSERVE`): settle in the userspace security talk before phase 4.
- May a program started on a text console open windows on the same user's desktop session?
- Fallback fonts for CJK and emoji.
- How ported programs' Ctrl shortcuts map to Super (phases 14–15).

## 13. Left to the builder
- Exact pixel values that fail the contrast test, keeping the look.
- Theme file format; program description format; how protocol versions are negotiated.
- Message encoding for §9 (after phase 4).
- Retained vs immediate-mode API style for `sumi-ui`.
- Bar button minimum width and overflow behaviour; Sumi menu grouping with many programs.
- Files: Trash location and format, undo depth, rename-pattern syntax details, file-type → program mapping format.
- Outline-drag fallback if moving full windows is too slow in QEMU.
- `bootlog` command name and log storage.
