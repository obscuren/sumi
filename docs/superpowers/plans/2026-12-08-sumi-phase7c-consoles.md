# Sumi Phase 7c (consoles: terminal, display manager, F12, borrowing) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Five real terminals on Ctrl+Alt+F1–F5 and the F12 log screen, each its own `consoled` process behind a display manager `dispd` that alone reads keyboard and mouse, draws the status row and lets a program borrow its console's whole screen and give it back intact.

**Architecture:**
- **Task 1:** the `rtc` driver publishes `/dev/rtc0` (wall clock for the status row and `std`'s `SystemTime`).
- **Tasks 2–3:** `alacritty_terminal` vendored and trimmed in `third_party/`, behind `sumi-term` (keys to bytes with the keyboard layout, the line discipline, theme, damage, a cell renderer on `sumi-glyphs`), all host-tested.
- **Task 4:** `dispd` claims the framebuffer, reads input, owns the switch keys, draws the status row, copies damaged rectangles of the screen in front, takes marks only from `logind`/`privd` through screen tickets, and survives its own crash. A new **consoles boot** tests it.
- **Task 5:** `consoled` is the terminal: session and job connections, the line discipline, input only to the foreground job, hang-up. A stand-in session holder, `termtest`, plays `logind` and the shell until plan 7d.
- **Task 6:** the F12 screen: `consoled` in log mode, `/svc/log`, unseen warnings.
- **Task 7:** borrowing the whole screen, Ctrl+Alt+Backspace.
- **Task 8** closes the stage.

**Tech Stack:** the `std` toolchain of plan 7b for `dispd`, `consoled`, `sumi-term`, `sumi-glyphs`; `alacritty_terminal` (Apache-2.0) with `vte`, `bitflags`, `unicode-width`, `arrayvec`, `base64`, `log`, `parking_lot`; `fontdue` with `assets/fonts/JetBrainsMono-Regular.ttf`. The `rtc` driver is `no_std` on 1.98.

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-consoles-design.md` §6, §7.3–7.4, §9, §10, §12.2–12.6, §19, §21. Plans 7a and 7b must be done.

## Global Constraints

All Global Constraints of plans 7a and 7b apply. In addition:

- **Screens** (spec §6.2, decided): `dispd` is the only reader of `/dev/kbd0` and `/dev/mouse0`; one `consoled` per console (1–5) and one in log mode (12), each supervised; Ctrl+Alt+F1–F5 and Super+F1–F5 switch, Ctrl+Alt+F12 and Super+F12 show the log, programs never see them; F6 does nothing and the row shows `6 —`; Ctrl+Alt+Backspace takes a borrowed screen back.
- **Status row** (spec §6.2 point 7, desktop §7.2): `■ Sumi · sumi    1 [2] 3 4 5 │ 6 —   12 log            jeff · Sun 7 Dec 14:03`; `12 log` dim normally, in the warning colour while unseen warnings exist; `■ login` / `■ admin` replace the left part while `logind`/`privd` hold the screen's input; only `logind` and `privd` set the mark and the user name. **Decided (spec §23):** the row is `BAR_HEIGHT_PX` (30) pixels high at the bottom, `face` background, `ink` text in `font_mono` at `FONT_MONO_PX`, text vertically centred; the current console drawn inverted (`term_bg` on `term_fg`); the seal in `seal`; `12 log` in `ANSI[8]` or, with unseen warnings, `STATUS_WARN`; spans separated as in the spec's line, the user and time right-aligned with `TERM_PADDING_PX` from the edge. Programs see a terminal one strip shorter.
- **Copy first** (spec §6.4): `dispd` copies only damaged rectangles of the screen in front; a switch copies the whole screen. No process holds a mapping that must be taken away, unless Task 4's contingency says otherwise.
- **Terminal** (spec §10): `TERM=xterm-256color`, `COLORTERM=truecolor`; the 16 basic colours and default foreground/background from `sumi-style` (`ANSI`, `TERM_FG`, `TERM_BG`, `TERM_CURSOR`); 256 and 24-bit colours as asked; scrollback **10 000 lines** (decided); cursor blinks (desktop §5.1; decided 530 ms on, 530 ms off, only while in front).
- **Line discipline and modes** (spec §12.3): canonical, echo, keys as events, newline mapping; cooked mode edits with echo, Backspace, Ctrl+U, Ctrl+W; Ctrl+D at the start of a line ends that job's input; raw mode gives Ctrl+C as the byte 0x03.
- **Input only to the foreground job** (spec §12.5): its `OpenInput` stream if one is open, else its stdin; background readers wait; background output is shown.
- **Settings file** (decided, desktop §8.1 "built into the image"): `/boot/etc/console.conf`, `key = value` lines: `hostname = sumi`, `keyboard = us`, `timezone = UTC` (or `UTC+HH:MM` / `UTC-HH:MM`; no time-zone database), and in test images only `test_log_frames = yes` and `test_crash_key = f11`. Unknown keys are an error logged once; the defaults hold.
- **Protocols** (`sumi-proto`, each with encode/decode, truncation and 10 000-input random tests): `rtc` 0xE00; `screen` 0x800–0x83F; `term` 0x900–0x93F; `log` 0xF00–0xF0F. Their messages are in the tasks.
- **Paths:** `/svc/display` (screen connections; only the consoles' views keep it), `/admin/display/marks` (only `logind`'s and `privd`'s views, from 7d; the consoles test config gives it to `termtest`), `/admin/login` (where a `consoled` hands over its session terminal; `logind` publishes it in 7d, `termtest` in the consoles boot), `/svc/log`, `/dev/rtc0`.
- **Host prerequisites:** network once for Task 2 (`git clone https://github.com/alacritty/alacritty /tmp/alacritty && git -C /tmp/alacritty checkout alacritty_terminal_v<version>`, then copy `alacritty_terminal/` into `third_party/`) and for cargo to fetch `vte`, `bitflags`, `unicode-width`, `arrayvec`, `base64`, `log`, `parking_lot` on the first build (`cargo fetch --manifest-path user-std/Cargo.toml` beforehand to work offline). A failed clone or fetch is an environment blocker, not a code failure.
- **Consoles boot** (new in `cargo xtask test`): the normal kernel with a consoles ramdisk (`user/testconf/consoles.conf` as `etc/services.conf`, `user/testconf/console.conf` as `etc/console.conf`, the test programs below), a monitor socket, at most 240 s. xtask's `image::compile` takes `Ramdisk::{Normal, Services, Consoles}` instead of `test_ramdisk: bool`.

## Review Focus

1. **A key held while switching screens** (Shift held on console 1, Ctrl+Alt+F2, Shift released on 2) must not leave console 1 thinking Shift is down when it comes back: `dispd` keeps modifier state itself and sends a release of every key still down to the screen it leaves. Test: `switch_releases_held_keys` (Task 4).
2. **`consoled` writing to its buffer while `dispd` copies it** must not show a half-drawn line: `consoled` draws, sends `Damage`, and draws again only after `Shown`. Test: host `damage_waits_for_shown` in `consoled`'s screen state (Task 5).
3. **A program in raw mode that crashes** (an editor) must leave its console in canonical mode with echo, keys as events, the main screen and the cursor shown: `consoled` restores the terminal when the foreground job's connection closes. Test: consoles boot `rawcrash` case (Task 5).
4. **A borrower that never presents** (stuck in a loop) must not stop the user switching away and back, or taking the screen back. Test: consoles boot `borrow_stuck` case (Task 7).
5. **The log screen when records arrive faster than it draws** (a service logging in a loop) must keep up by skipping to the newest records and saying how many it skipped (`N lines dropped`), not fall ever further behind. Test: host `log_view_reports_gaps` and consoles boot `log_flood` case (Task 6).

---

### Task 1: The `rtc` driver and `/dev/rtc0`

**Files:**
- Create: `crates/sumi-rtc/{Cargo.toml,src/lib.rs,src/tests.rs}` (`no_std`), `crates/sumi-proto/src/rtc.rs`, `user/rtc/{Cargo.toml,src/main.rs}`.
- Modify: `Cargo.toml`, `user/devd/src/main.rs` (match `isa:rtc`), `crates/sumi-config/src/lib.rs` (`Match::Isa` accepts `rtc`), `user/conf/drivers.conf`, `xtask/src/user.rs`, `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/time.rs` (`SystemTime` from `/dev/rtc0`), `user/testprogs/src/bin/selftest.rs`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-rtc`): `pub struct Cmos { pub seconds: u8, minutes, hours, day, month, year, century: Option<u8>, status_b: u8 }`; `pub fn to_unix(c: &Cmos) -> Option<i64>` (BCD or binary per status B bit 2; 12-hour per bit 1 with the PM bit; century from the FADT's century register if given, else 20); `pub fn read_stable(read: impl FnMut(u8) -> u8) -> Cmos` (waits for update-in-progress clear, reads twice until equal, at most 10 tries).
- Produces (`sumi-proto::rtc`): `GET_TIME: u32 = 0xE00` → reply `{ unix_seconds: i64, nanos: u32 }`.
- Produces (`devd`): `isa:rtc` gives ports 0x70–0x71 and no interrupt. `drivers.conf`: `[driver rtc]`, `match = isa:rtc`, `program = /boot/bin/rtc`, `publish = rtc:/dev/rtc0`, `limits = max_priority:20 reserve_frames:32 reserve_kernel_bytes:128K`.
- Produces (`rtc`): answers `GetTime` by reading the CMOS each time; any number of readers.
- `std`: `SystemTime::now()` reads `/dev/rtc0` once per process (lazily, under a `Once`) and adds the monotonic clock since; without it, `UNIX_EPOCH` plus the monotonic clock as before.

- [ ] **Step 1: Write the failing tests.** Host (`sumi-rtc`): `bcd_24h` (`2026-12-07 14:03:09` in BCD gives the Unix seconds the test computes from days since 1970), `binary_12h_pm`, `midnight_12am`, `rejects_month_13`, `read_stable_retries_until_equal`. Host (`sumi-proto`): `rtc_round_trips` and the random-input loop. `selftest` check `rtc_time`: `GetTime` on `/dev/rtc0` gives a year (from the seconds) of at least 2026; logs `selftest  rtc_time passed`. The normal boot expects (`devd`, `rtc → /dev/rtc0`).
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5: Invariants.** D1's list gains `rtc` (ports 0x70–0x71 only).
- [ ] **Step 6:** Commit (`feat: rtc driver and /dev/rtc0`).

### Task 2: `alacritty_terminal`, vendored and trimmed

**Files:**
- Create: `third_party/alacritty_terminal/` (the crate's source at a pinned upstream commit, with `LICENSE-APACHE` and its notice files), `third_party/alacritty_terminal/SUMI.md`.
- Modify: `docs/invariants.md` (T-section).

**Interfaces:**
- Pinned commit (decided): the commit of the newest `alacritty_terminal_v*` release tag of `https://github.com/alacritty/alacritty` on the day (needs network: `git clone`); recorded in `SUMI.md` with the date, as `third_party/brush/SUMI.md` does.
- Removed (spec §10.2): `src/tty/`, `src/event_loop.rs`, `src/vi_mode.rs`, `src/term/search.rs`, and every reference to them (the `Term` methods for vi mode and search, `tty`-only event types). Dependencies dropped: `regex-automata`, `polling`, `rustix`, `rustix-openpty`, `signal-hook`, `libc`, `home` (and `windows-sys`, `miow`, `piper` if listed). Kept: `vte`, `bitflags`, `unicode-width`, `arrayvec`, `base64`, `log`, `parking_lot`; `serde` off. The manifest's `workspace = true` keys get their values written in. Each change is a numbered patch in `SUMI.md` with its reason.
- Keeps: terminal state and every escape sequence, the grid with scrollback and reflow, selection, synchronised output (DEC 2026), bracketed paste, the alternate screen, mouse modes, the kitty keyboard protocol's state.

- [ ] **Step 1:** Vendor the crate at the pin and run its tests unchanged on the host: `cd third_party/alacritty_terminal && cargo +1.98 test`. Expected: PASS (the baseline; record the count in `SUMI.md`).
- [ ] **Step 2: Trim** as in Interfaces; measure the source size before and after (`du -sk src`) and record both (the spec expects about 40% less).
- [ ] **Step 3:** Run `cargo +1.98 test` again. Expected: PASS for every test that does not exercise removed code (those are removed with it, listed in `SUMI.md`). `cargo +1.98 tree` lists none of the dropped crates.
- [ ] **Step 4: Invariants.** New **T3. `alacritty_terminal` is pinned to one upstream commit, trimmed, and every change to it is written down** (`third_party/alacritty_terminal/SUMI.md`) **convention**.
- [ ] **Step 5:** Commit (`feat: vendor alacritty_terminal, trimmed`).

### Task 3: `sumi-glyphs` and `sumi-term`

**Files:**
- Create: `user-std/sumi-glyphs/{Cargo.toml,src/lib.rs}`, `user-std/sumi-term/{Cargo.toml,src/{lib.rs,keys.rs,layout.rs,discipline.rs,modes.rs,theme.rs,render.rs,screen.rs},tests/{xterm_cases.rs,keys.rs,discipline.rs,render.rs}}`.
- Modify: `user-std/Cargo.toml` (members and default members).

**Interfaces:**
- Produces (`sumi-glyphs`, std; shared by `sumi-term` and `dispd`): `GlyphCache::new(font: &'static [u8], px: f32) -> GlyphCache`; `cell_size(&self) -> (u32, u32)` (advance of `M`, line height rounded up); `draw(&mut self, c: char, fg: u32, bg: u32, dst: &mut [u32], stride: usize, x: u32, y: u32, cells: u8)` (cached coverage, blended in the pixel format given at `new_for(format)`); a character the font lacks draws a replacement box `cells` cells wide.
- Produces (`sumi-term`):
  - `keys::encode(key: Key, mods: Mods, modes: &KeyModes, layout: &Layout) -> KeyOutput` where `Key` is a HID usage, `Mods` bits Shift/Ctrl/Alt/Super, `KeyModes { app_cursor, app_keypad }` and `KeyOutput::{Bytes(SmallVec<[u8; 16]>), None}`: xterm encoding (`ESC [ A`, `ESC O A` in application cursor mode, `ESC [ 1 ; 5 A` with Ctrl, F1–F12, Home/End/PgUp/PgDn/Insert/Delete, Alt as an ESC prefix, Ctrl+letter as 0x01–0x1A, Ctrl+Space 0x00, Backspace 0x7F).
  - `layout::Layout::by_name(&str) -> Option<&'static Layout>` (decided format: compiled-in Rust tables of HID usage → (plain, shift, altgr) chars; only `us` in phase 7); `layout.char_for(usage, mods) -> Option<char>`.
  - `modes::Modes { canonical: bool, echo: bool, keys_as_events: bool, map_newline: bool }` with `Modes::COOKED` (all true) and `Modes::RAW` (all false).
  - `discipline::Discipline::new() -> Self`; `key(&mut self, modes: &Modes, input: KeyInput) -> Vec<DisciplineOut>` where `KeyInput::{Bytes(..), Interrupt, Suspend, Quit, EndOfLine}` comes from keys + Ctrl state, and `DisciplineOut::{Echo(bytes), Deliver(bytes), Event(SessionEvent), EndOfInput}`; cooked: a line buffer (at most 4096 bytes; past it Backspace still works and other keys ring nothing), echo, Backspace, Ctrl+U, Ctrl+W, Enter delivers the line with `\n`, Ctrl+D on an empty line is `EndOfInput`, elsewhere delivers what is buffered; keys as events: Ctrl+C, Ctrl+Z, Ctrl+\\ become `Event` and the line buffer is dropped; raw: everything is `Deliver`.
  - `screen::Terminal::new(cols, rows, scrollback: usize) -> Terminal`: wraps alacritty's `Term` with a no-op event listener; `feed(&mut self, bytes: &[u8])`; `resize(cols, rows)`; `damage(&mut self) -> Vec<CellRange>` (lines and column ranges changed since the last call; whole screen after a scroll or a mode switch); `cell(row, col) -> CellView { c: char, fg: Rgb, bg: Rgb, flags }`; `cursor() -> Option<(row, col, shape)>`; `modes() -> TermModes { app_cursor, app_keypad, alt_screen, mouse, bracketed_paste, sync_update }`; `scroll_display(lines: i32)`, `reset_display_offset()`; `reset(&mut self)` (back to the main screen, cursor shown, modes off: §12.5's restore).
  - `render::Renderer::new(format, cell: (u32, u32)) -> Renderer`; `draw(&mut self, term: &Terminal, ranges: &[CellRange], dst: &mut [u32], stride: usize, cursor_on: bool) -> Vec<Rect>` (draws only the ranges, returns their pixel rectangles); `theme::resolve(color: alacritty Color) -> u32` (named 0–15 and default colours from `sumi-style`, 256 and 24-bit as asked).

- [ ] **Step 1: Write the failing tests** (host, `cargo test --manifest-path user-std/Cargo.toml -p sumi-term`):
  - `xterm_cases.rs` (vttest-style, each a byte string fed to an 80×24 terminal and the resulting cells or cursor checked): SGR 31 then text gives red cells; 38;2;1;2;3 gives that 24-bit colour; 38;5;196 the 256-colour value; CUP, CUU/CUD/CUF/CUB; ED 2 and EL 0/1/2; DECSTBM 5–10 then LF at row 10 scrolls only the region; IL/DL; ICH/DCH; DECSC/DECRC; `?1049h` enters the alternate screen (main contents kept, restored on `?1049l`); `?2026h` … `?2026l` reports no damage until the end; `?2004h` sets bracketed paste; `?1000h`/`?1006h` set mouse modes; `あ` takes two cells and moves the cursor by two; a combining accent stays in its base cell; 30 lines into a 24-line screen keep 6 in scrollback; `RIS` resets.
  - `keys.rs`: Up is `ESC [ A`, and `ESC O A` with `app_cursor`; Ctrl+Up `ESC [ 1 ; 5 A`; F5 `ESC [ 1 5 ~`; Ctrl+C `0x03`; Alt+x `ESC x`; Shift+a `A` on `us`; Backspace `0x7F`; Ctrl+Space `0x00`.
  - `discipline.rs`: typing `ab`, Backspace, `c`, Enter in cooked mode echoes `a b \b \b c \r\n` and delivers `ac\n`; Ctrl+U clears the line (echo erases it); Ctrl+W removes the last word; Ctrl+D on an empty line is `EndOfInput`, after `xy` it delivers `xy`; with keys as events Ctrl+C is `Event(Interrupt)` and drops `xy`; in raw mode Ctrl+C is `Deliver([0x03])`; echo off delivers without echo; a 5000-byte line is capped at 4096.
  - `render.rs`: drawing one cell changes only that cell's pixel rectangle; a missing glyph (U+1F600) draws the box over two cells; the cursor cell is inverted when `cursor_on`; `damage` after printing one character is that one cell.
- [ ] **Step 2:** Run them. Expected: FAIL (no crate).
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run them. Expected: PASS. Also `cargo xtask test` (nothing on target uses it yet; the `std` toolchain build of `sumi-term` for `x86_64-unknown-sumi` is checked by building it there: xtask builds `user-std` default members for the target too). Expected: PASS.
- [ ] **Step 5:** Commit (`feat: sumi-term: keys, line discipline, renderer over alacritty_terminal`).

### Task 4: `dispd`, the screen protocol and the consoles boot

**Files:**
- Create: `crates/sumi-proto/src/screen.rs`, `user-std/dispd/{Cargo.toml,src/{main.rs,state.rs,status.rs,keys.rs,copy.rs,settings.rs}}`, `user-std/screentest/{Cargo.toml,src/main.rs}` (a test screen), `user/testconf/{consoles.conf,console.conf}`, `user/conf/console.conf`.
- Modify: `crates/sumi-proto/src/{lib.rs,tests.rs}`, `crates/sumi-blit/src/lib.rs` (`borrow_scale`), `user/conf/services.conf` (`dispd`; `devdemo` no longer reads input), `user/devdemo/src/main.rs` (drop the keyboard and mouse), `xtask/src/{main.rs,image.rs,user.rs}` (the consoles ramdisk and boot), `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-proto::screen`):
  - On a screen connection (`/svc/display`): `ATTACH 0x800 { screen: u8 }` (1–5 or 12; `BUSY` if attached) → `{ width: u32, height: u32, stride: u32, ticket: [u8; 16] }` + one handle, the screen's pixel object (`READ | WRITE | MAP`, the area above the status row, framebuffer format); `DAMAGE 0x801 { rects: ≤ 64 × (x, y, w, h: u32) }` (event from the screen); `SHOWN 0x802`, `FRONT 0x803`, `BACK 0x804`, `INPUT 0x805 { events: ≤ 64 × ScreenInput { time_ns: u64, kind: u16, code: u16, value: i32, mods: u16 } }` (events to the screen; `kind`/`code`/`value` as `sumi-proto::input`, `mods` Shift 1, Ctrl 2, Alt 4, Super 8); `UNSEEN 0x806 { count: u32 }` (from screen 12); `BORROW 0x807` and `TAKE_BACK 0x808` (Task 7).
  - On the marks connection (`/admin/display/marks`): `SET_MARK 0x820 { ticket: [u8; 16], mark: u8 }` (0 none, 1 login, 2 admin); `SET_USER 0x821 { ticket: [u8; 16], name: str8 ≤ 32 }`; an unknown ticket is `NOT_FOUND`.
- **Decision: a screen ticket is 16 random bytes** (`random_get`), not a handle. The spec (§6.2 point 7) asks for "a handle that names that screen and that the console can only pass on"; the kernel has no way for `dispd` to tell which of its screens a handle passed back to it names (handles carry no comparable object identity), and the property the spec wants holds with bytes: a console has no marks connection, so it cannot set a mark for itself, and nobody can name another screen without that screen's 128 random bits. `dispd` makes a new ticket each time a screen attaches.
- Produces (`dispd`; bootstrap `debug_log`, `ns`, `outgoing`, `framebuffer`; config below):
  - claims the framebuffer (logs `dispd  claimed the screen 1920x1200`), reads `/boot/etc/console.conf`, `/dev/rtc0` once (wall time = that plus the monotonic clock since; the row updates each minute), opens `/dev/kbd0` and `/dev/mouse0` (`open_wait`, 10 s).
  - publishes `""` as `/svc/display` and node `marks` as `/admin/display/marks` (node pairs, as `devd`'s `admin`); a connection's kind is decided by how it was opened, never by a uid (N10).
  - keeps modifier state; acts on its own keys and forwards the rest to the front screen as `INPUT`; switching sends `BACK` to the old screen with a release for every key still down there (Review Focus 1), `FRONT` to the new one, copies it whole and redraws the row.
  - copies a front screen's `DAMAGE` rectangles with `sumi_blit::copy_rect` and answers `SHOWN`; a screen not in front gets `SHOWN` at once and nothing is copied. Damage arriving before `SHOWN` is merged (at most 64 rectangles, else the bounding box).
  - draws the status row with `sumi-glyphs`; marks and the user name per screen come only from the marks connection.
  - with `test_log_frames = yes`: after every switch, logs `dispd  front N matches its buffer` if the framebuffer's area (read back) has the same `crc32` as the screen's object, else `dispd  front N does not match its buffer`; logs `dispd  screen N mark login|admin|none` and `dispd  unseen N`. With `test_crash_key = f11`: Ctrl+Alt+F11 makes it panic on purpose.
  - On its first start it measures and logs, once: `dispd  copy: frame N ms, x6 N ms` (Task 1 of plan 7a, now with SSE).
- **Contingency (from plan 7a Task 1):** if these two numbers miss the targets (frame > 30 ms, ×6 > 20 ms) after copying only damaged rows, record it in the follow-ups and insert a task before Task 7, **"Revocable framebuffer views"**: kernel `framebuffer_lend(claim) → memory object` over the claimed pages and `framebuffer_revoke(claim)`, which replaces those pages in every mapping of the lent object with a private zeroed scratch object of the same size (so a borrower drawing after `LOST` writes nowhere visible and is not killed), with a TLB shootdown before it returns; `dispd` lends it only to a native-size 32-bit borrower in front and revokes on every switch away and on take-back; tests: a borrower's writes after revoke do not reach the framebuffer (`crc32` unchanged) and the borrower keeps running. Scaled borrowers keep copying. Without a miss, no such task.
- Configs: normal and consoles: `[service dispd] parent = init, program = /boot/bin/dispd, restart = always, grants = framebuffer, ns = /boot /dev/kbd0 /dev/mouse0 /dev/rtc0, publish = /svc/display marks:/admin/display/marks, limits = max_priority:24 reserve_frames:4096 reserve_kernel_bytes:2M`.
- Consoles boot: `consoles.conf` holds `devd` (i8042, rtc; no disk driver), `dispd`, a `consoles` supervisor (`parent = init`, `ns = /boot /svc/display /admin/login /dev/rtc0`) with `screentest` instances (this task; Task 5 replaces them with `consoled`).
- `screentest` (args: its screen number): attaches, fills its object with a colour from its number, sends one full `DAMAGE`, logs `screentest  attached N`, and on `FRONT` redraws. Instance 3 also sends `SET_MARK` on its screen connection (expects `ACCESS_DENIED`, logs `screentest  mark refused`) and tries `ns::open("/admin/display/marks")` (expects `NOT_FOUND`).
- `sumi-blit::borrow_scale(w, h, screen_w, screen_h, aspect_43: bool) -> (u32, u32)` (for Task 7, host-tested here): square: the largest `s` with `w·s ≤ W` and `h·s ≤ H`; 4:3 (spec §9.4 B, decided general rule: pixel aspect `4h : 3w`): for `sy` from the largest that fits down to 1, `sx = round(sy · 4h / 3w)` (at least 1), first that fits.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-proto`): `screen` messages round-trip; truncations `BAD_MESSAGE`; 10 000 random inputs.
  - Host (`sumi-blit`): `borrow_scale(320, 200, 1920, 1170, false) == (5, 5)` (the row is shown) and `(…, 1920, 1200, false) == (6, 6)` (hidden while borrowed); `(320, 200, 1920, 1200, true) == (5, 6)`; `(1920, 1200, 1920, 1200, false) == (1, 1)`; `(4000, 10, 1920, 1200, _)` gives `(1, 1)` only if it fits, else `(0, 0)` (refused).
  - Host (`dispd`, its `state.rs` has no system calls): `switch_releases_held_keys` (Review Focus 1: Shift down on 1, switch to 2: screen 1 gets Shift up, screen 2 never gets the Shift down); `own_keys_never_forwarded` (Ctrl+Alt+F1–F5, F12, Super+F1–F5, Ctrl+Alt+F6, Ctrl+Alt+Backspace reach no screen; F6 changes nothing); `damage_merged_while_waiting`; `status_row_text` (the spec's line from a state with console 2 in front, user `jeff` on 2, unseen 0; with unseen 3 the `12 log` span has the warning colour; with mark login on 2 the left part is `■ login`).
  - **The framebuffer-kill test moved here from plan 7b** (its follow-ups, "Moved to 7c", ruling G17): a test that kills a process while it holds a live framebuffer mapping, which `dispd` is the first program to do. The consoles boot's `Ctrl+Alt+F11` crash is that kill if `dispd` holds the mapping then; check that it does (the take-back runs when the object's last handle and last mapping go), and otherwise add a ktest that kills the claimant with its mapping live and checks the framebuffer comes back.
  - Consoles boot script: `Expect(dispd, "claimed the screen 1920x1200")`, `Seen(screentest, "attached 1")` … `attached 5`, `Seen(screentest, "mark refused")`, `Monitor("sendkey ctrl-alt-f2")`, `Expect(dispd, "front 2 matches its buffer")`, `Monitor("sendkey ctrl-alt-f11")`, `Expect(fb, "display manager ended")`, `Expect(init, "dispd crashed")`, `Expect(dispd, "claimed the screen")`, `Expect(dispd, "front 1 matches its buffer")` (the framebuffer handover and take-back after `dispd` dies, spec §21). Fail on (`dispd`, `does not match`).
  - Normal boot: expects (`dispd`, `claimed the screen 1920x1200`) and no longer `devdemo` key lines.
- [ ] **Step 2:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run them. Expected: PASS. Record `dispd`'s `copy:` numbers in the commit message.
- [ ] **Step 5: Invariants.** New **D7. Only `dispd` reads input devices; programs get keys only from the screen in front** (spec §19) (`dispd`'s config and `keys.rs`; `/dev/kbd0`'s one reader, D3; `own_keys_never_forwarded`, the consoles boot) **tested**. New **D8. Only `logind` and `privd` set a screen's mark or user, through its ticket on the marks connection; a console never can** (`SetMark` handling in `dispd`, `/admin/display/marks` in no console's view; `screentest` instance 3, `status_row_text`) **tested**. B12 adds the consoles boot's take-back check.
- [ ] **Step 6:** Commit (`feat: dispd: screens, input, status row, damage copies`).

### Task 5: `consoled`, the terminal

**Files:**
- Create: `crates/sumi-proto/src/term.rs`, `user-std/consoled/{Cargo.toml,src/{main.rs,session.rs,jobs.rs,screen.rs}}`, `user-std/termtest/{Cargo.toml,src/main.rs}`, `user-std/rawcrash/{Cargo.toml,src/main.rs}`.
- Modify: `crates/sumi-proto/src/{lib.rs,tests.rs}`, `user/conf/services.conf` (the consoles), `user/testconf/consoles.conf`, `xtask/src/{main.rs,user.rs}`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-proto::term`):
  - `consoled` → `/admin/login`: `ATTACH_CONSOLE 0x920 { console: u8, ticket: [u8; 16] }` + one handle, the client end of a new **session connection**.
  - Session connection (held by `logind`, then the shell as `tty`): `OPEN_JOB 0x900` → `{ job: u32 }` + four handles: stdin read end (a stream), stdout and stderr write ends (streams), and the client end of a new **job connection**; `SET_FOREGROUND 0x901 { job: u32 }` (0: none); `GET_SIZE 0x902` → `{ cols: u16, rows: u16, width: u32, height: u32 }`; `RESIZED 0x903` (event, same body); `EVENT 0x904 { kind: u8 }` (event: 1 interrupt, 2 suspend, 3 quit).
  - Job connection (held by a job's programs as `tty`; the shell's own job's as `tty:job`): `GET_SIZE`/`RESIZED` as above; `SET_MODES 0x910 { canonical, echo, keys_as_events, map_newline: bool }`; `GET_MODES 0x911`; `OPEN_INPUT 0x912` → one handle, a stream read end; `BORROW 0x913` (Task 7). `SET_MODES`, `OPEN_INPUT` and `BORROW` from a job not in front are `UNAVAILABLE` (spec §12.2).
- Produces (`consoled`; args: the console number 1–5, or `log` (Task 6); bootstrap `debug_log`, `ns`):
  - attaches screen N on `/svc/display` (reopening with `open_wait` whenever `dispd` goes away, then sending its whole screen), builds `sumi_term::Terminal` for its cell grid, renders with `Renderer` into the screen object; **decided (spec §23): one buffer**, drawn only between `SHOWN` and the next `DAMAGE` (Review Focus 2), damage collected meanwhile.
  - prints `Sumi 0.1.0 on sumi, console N`, a blank line, then hands a session connection to `/admin/login` (`open_wait`, retried every 2 s; meanwhile the line `waiting for the login service` in `ANSI[8]`).
  - keys from `INPUT`: Shift+PgUp/PgDn scroll the view, any other key returns it to the bottom; otherwise `keys::encode` (with the layout from `console.conf`) → `Discipline` with the foreground job's modes → echo to the terminal, bytes to the foreground job's `OPEN_INPUT` stream if one is open, else its stdin (spec §12.5; with no foreground job, at most 4096 bytes wait for the next one), `EndOfInput` closes that job's stdin write end, `Event` goes on the session connection.
  - reads every job's stdout and stderr (foreground and background) into the terminal; with `map_newline` it maps `\n` to `\r\n`.
  - a job ends when its job connection's last handle closes (`PEER_CLOSED`); if it was in front, `consoled` restores the terminal (`Terminal::reset`, modes back to `COOKED`, any borrow ended) and the foreground becomes none (Review Focus 3).
  - the session connection closing is the hang-up (spec §12.6): `consoled` ends every job's streams, clears the screen and attaches a new session to `/admin/login`.
  - cursor blinks only while in front (`FRONT`/`BACK`).
- Configs: normal: `[supervisor consoles] parent = init, restart = always, ns = /boot /svc/display /admin/login /dev/rtc0` with `[service console1]` … `[service console5]` (`program = /boot/bin/consoled`, `restart = always`, `args = 1` … `5`). `/admin/login` is published by nobody until plan 7d: the consoles wait. Consoles test config: the same, plus `termtest` (`parent = init`, `publish = /admin/login`, `grants = job`, `ns = /boot /admin/display/marks`).
- `termtest` (the stand-in for `logind` and the shell): accepts `ATTACH_CONSOLE`; on console 2's session: `SET_MARK` with that ticket (expects OK; `dispd` logs `screen 2 mark login`), then a wrong ticket (expects `NOT_FOUND`); `OPEN_JOB`, spawns `/boot/bin/rawcrash` into a child job with `fd:0`–`fd:2` and `tty` from it, sets it in front, and logs each session `EVENT` as `termtest  event interrupt|suspend|quit on 2`; on the job's end it opens a second job that reads one line from stdin in cooked mode and logs `termtest  line "<text>"`.
- `rawcrash`: sets raw mode and the alternate screen, prints `rawcrash  ready`, reads one byte, then crashes (null dereference).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-proto`): `term` messages round-trip, truncations, random inputs.
  - Host (`consoled`'s `jobs.rs` and `screen.rs`, no system calls): Review Focus 2 `damage_waits_for_shown` (a second draw before `SHOWN` only merges damage; after `SHOWN` it draws); `input_goes_only_to_the_foreground` (two jobs; keys reach only the front one; with an `OPEN_INPUT` stream open, there and not stdin); `background_reader_waits`; `mode_change_refused_from_background`; `restore_on_foreground_end` (Review Focus 3: raw + alt screen + hidden cursor, then the job ends: `COOKED`, main screen, cursor shown); `typeahead_kept_for_next_job` (4096 bytes kept, the rest dropped).
  - Consoles boot (screentests replaced by consoles): `Seen(console1, "attached")` … `console5`; `Monitor("sendkey ctrl-alt-f2")`, `Expect(rawcrash, "ready")`, `Monitor("sendkey ctrl-c")` → raw mode: no session event, the byte reaches `rawcrash`, which crashes; `Expect(termtest, "job 1 ended")`; then the cooked job: `Monitor("sendkey h")`, `Monitor("sendkey i")`, `Monitor("sendkey ret")`, `Expect(termtest, "line \"hi\"")`; `Monitor("sendkey ctrl-c")` in cooked mode with keys as events: `Expect(termtest, "event interrupt on 2")`; `Expect(dispd, "front 2 matches its buffer")` after `sendkey ctrl-alt-f1` and back.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** New **D9. Key input reaches only the foreground job: its `OpenInput` stream, else its stdin** (spec §19) (`consoled` `jobs.rs`; `input_goes_only_to_the_foreground`, `background_reader_waits`, the consoles boot) **tested**. New **D10. A console's terminal is restored when its foreground job ends, however it ends** (`restore_on_foreground_end`, the `rawcrash` boot case) **tested**.
- [ ] **Step 6:** Commit (`feat: consoled: the terminal, session and job connections`).

### Task 6: The F12 log screen and `/svc/log`

**Files:**
- Create: `crates/sumi-proto/src/log.rs`, `user-std/consoled/src/logview.rs`, `user/testprogs/src/bin/warner.rs`.
- Modify: `user-std/consoled/src/main.rs` (log mode), `user/conf/services.conf` (`logscreen`), `user/testconf/consoles.conf`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-proto::log`): `READ 0xF00 { from_seq: u64, max_bytes: u32 }` → `{ next_seq: u64 }` + the records in `LogRecord` wire form (at most `max_bytes`, at most 60 KiB); `PANIC_REPORT 0xF01` → the kept text (empty: none).
- **Decision (spec §7.5, §23, how `bootlog` reads the log): the log screen serves `/svc/log`.** It already holds the only log reader a user-facing program needs and keeps every record it has read (up to its 10 000-line scrollback); session views keep `/svc/log` (plan 7d), so `bootlog` (plan 7e) is a plain command. No new service; what F12 shows anyone at the keyboard, `bootlog` shows a logged-in user.
- Produces (`consoled log`; bootstrap adds `log_source`): attaches screen 12; creates a log reader and reads from the oldest record; draws each record in the boot log's table form (desktop §6.3: time in `ANSI[8]`, tag padded to 8, message, the status word at column 74 coloured `ok` green, `warn` yellow, `error` red); a jump in sequence numbers draws `N lines dropped` in `ANSI[8]` (Review Focus 5: when more than 512 records are waiting, it skips to the newest 512 and says how many it skipped); keys: Shift+PgUp/PgDn scroll, `l` cycles the level filter all → warnings and errors → errors only (decided key; the current filter is shown on the last line), End returns to the live tail; counts `warn`/`error` records that arrived while not in front and sends `UNSEEN { count }` on each change, 0 on `FRONT`. Serves `/svc/log` from its kept records and the log source's `log_panic_report`.
- Configs: `[service logscreen] parent = init, program = /boot/bin/consoled, args = log, restart = always, grants = log_source, ns = /boot /svc/display, publish = /svc/log`.
- `warner`: logs `warner  something to see` at `LOG_WARN` once, after 2 s; with the argument `flood`, logs `warner  flood N` at `LOG_INFO` for N in 1..=5000 without pausing.

- [ ] **Step 1: Write the failing tests.**
  - Host: `log` messages round-trip; `logview`'s `log_view_reports_gaps` (records 1–10 then 600–700: a `589 lines dropped` line between), `filter_cycles` (all → warn+error → error → all), `table_columns` (a record renders as `  843.002  apps     echo crashed …` with the status word at column 74).
  - Consoles boot: `logscreen` and `warner` added; `Expect(warner, "something to see")`, `Expect(dispd, "unseen 1")`, `Monitor("sendkey ctrl-alt-f12")`, `Expect(dispd, "front 12 matches its buffer")`, `Expect(dispd, "unseen 0")`; `termtest` reads `/svc/log` `READ { 0, 60 KiB }` and logs `termtest  log has devd` if a record tagged `devd` is there; Review Focus 5 `log_flood`: `warner flood` (a second instance, args `flood`) logs 5000 lines in a tight loop; after it starts, `Monitor("sendkey ctrl-alt-f1")`, `Monitor("sendkey ctrl-alt-f12")`, and the boot must see `dispd  front 12 matches its buffer` within 10 s (a `run_until` deadline), so the screen kept up.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** B11 adds: the log screen holds the log source and serves `/svc/log` read-only; `consoled` for consoles 1–5 never gets `log_source` (config).
- [ ] **Step 6:** Commit (`feat: the F12 log screen and /svc/log`).

### Task 7: Borrowing the whole screen

**Files:**
- Create: `user-std/borrowtest/{Cargo.toml,src/main.rs}`.
- Modify: `crates/sumi-proto/src/{screen.rs,term.rs,tests.rs}` (borrow messages), `user-std/dispd/src/{state.rs,copy.rs,main.rs}`, `user-std/consoled/src/{jobs.rs,main.rs}`, `user-std/termtest/src/main.rs`, `user/testconf/consoles.conf`, `xtask/src/main.rs`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-proto`):
  - Job connection `BORROW 0x913 { width: u32, height: u32, format: u8, aspect: u8 }` (`width = height = 0`: native; format 32 or 8; aspect 0 square, 1 4:3) → `{ width, height, stride, scale_x, scale_y }` + four handles: buffers A and B (`READ | WRITE | MAP`), the input channel, the control channel.
  - Screen connection `BORROW 0x807` (same body, from `consoled` for its screen) and `TAKE_BACK 0x808` (event to the screen).
  - Control channel: `PRESENT 0x840 { buffer: u8, rects: ≤ 64 }` → `PRESENTED 0x841` (event, after the copy; never while lost); `LOST 0x842`, `REGAINED 0x843` (events); `SET_PALETTE 0x844 { rgb: [u8; 768] }`. Input channel: `INPUT 0x805` events, keys and raw mouse motion and buttons.
- Produces (`consoled`): accepts `BORROW` only from the foreground job (`UNAVAILABLE` otherwise, spec §9.2), forwards it on its screen connection and hands the reply's handles to the job; on `TAKE_BACK` sends `EVENT { interrupt }` on the session (spec §9.5); a foreground job ending also ends its borrow (§12.5). Its own buffer is never given to anyone, so the console comes back as it was.
- Produces (`dispd`): **decided (spec §23): two buffers** per borrow. Scale by `borrow_scale` against the whole screen (the status row is hidden while borrowed), centred, bars in `ANSI[0]`; copies a presented buffer's rectangles scaled (`scale_blit` or `scale_blit_indexed` with the palette); sends `LOST` on switching away (stops copying), `REGAINED` and shows the latest presented buffer on return. **Ending is one path:** when the control or input channel closes (exit, crash, kill), `dispd` drops the borrow and copies the console's own buffer whole. Ctrl+Alt+Backspace while borrowed closes `dispd`'s ends, shows the console and sends `TAKE_BACK`. With `test_log_frames`: `dispd  borrow on N: WxH x SX,SY`, `dispd  borrow on N ended (channels closed|taken back)` and the existing `front N matches its buffer`.
- `borrowtest` (args `present`, `crash` or `stuck`): borrows 320×200 32-bit square; `present` fills a pattern, presents in a loop paced on `PRESENTED`, logs `borrowtest  presenting`; `crash` presents twice then crashes mid-frame; `stuck` borrows and never presents, spinning.
- `termtest` gains on console 3 a sequence: run `borrowtest present`, then `crash`, then `stuck`, each in its own job set in front, logging `termtest  job N ended`.

- [ ] **Step 1: Write the failing tests.**
  - Host: borrow messages round-trip; `dispd` state: `borrow_hides_row_and_scales` (the row is not drawn while borrowed; scale (6, 6) and offset (0, 0)); `lost_stops_presented` (no `PRESENTED` while lost); `channel_close_restores_console`; `borrow_refused_from_background` (`consoled` `jobs.rs`).
  - Consoles boot: `Monitor("sendkey ctrl-alt-f3")`; `Expect(dispd, "borrow on 3: 320x200 x 6,6")`, `Expect(borrowtest, "presenting")`, `Monitor("sendkey ctrl-alt-f1")`, `Monitor("sendkey ctrl-alt-f3")`, `Monitor("sendkey ctrl-alt-backspace")`, `Expect(dispd, "borrow on 3 ended (taken back)")`, `Expect(termtest, "event interrupt on 3")`, `Expect(dispd, "front 3 matches its buffer")`; then `crash`: `Expect(dispd, "borrow on 3 ended (channels closed)")`, `Expect(dispd, "front 3 matches its buffer")` (a borrower killed mid-frame returns the console, spec §21); then Review Focus 4 `stuck`: `Monitor("sendkey ctrl-alt-f1")`, `Expect(dispd, "front 1 matches its buffer")`, `Monitor("sendkey ctrl-alt-f3")`, `Monitor("sendkey ctrl-alt-backspace")`, `Expect(dispd, "borrow on 3 ended (taken back)")`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** New **D11. A borrowed screen returns when its channels close; nothing else needs to happen** (spec §19) (`dispd`'s borrow end; `channel_close_restores_console`, the `crash` boot case) **tested**. D7 adds: while borrowed, keys go to the borrower's input channel, never to the console; Ctrl+Alt+Backspace never reaches it.
- [ ] **Step 6:** Commit (`feat: borrowing the whole screen; Ctrl+Alt+Backspace takes it back`).

### Task 8: Close the stage

- [ ] **Step 1:** Follow-ups: what 7c built (commits); `dispd`'s measured copy numbers and whether the contingency ran; the console font gaps (`→`, `…`) are gone on consoles (JetBrains Mono at run time has them) but stay for the kernel's boot font; invariants "As of" line.
- [ ] **Step 2:** By eye: `cargo xtask run`; the screen shows console 1 with the status row; Ctrl+Alt+F2, F12 and back work; record a `cargo xtask screenshot` path in the commit message.
- [ ] **Step 3:** Run `cargo test`, the `user-std` tests and `cargo xtask test` three times. Expected: 3/3 PASS.
- [ ] **Step 4:** Commit (`docs: phase 7c as built`).
