# Assistant round 3: Kokoro's interface — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (recommended) or superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Press Super+Space, type "which orders are open?", and read the answer above the smaller desktop, with a red 1 and 2 in the text and on the rows it means.
Type "te" and press Enter, and Suzuri opens. Press Super+Space again, and every window is exactly where it was.

**Architecture:** `windowd` learns to keep room at the top edge and gets one new role, the sheet. `windowd` itself opens and closes it. Kokoro stays a sealed ordinary app (round 2, Tasks 16 and 17) with
three more rights in the same table: the sheet, pointing, and listing and opening apps. It has **one surface in two forms**, window or sheet, over one conversation.
It starts with the login and stays hidden. Each thing in a shared window gets a name in the text for the model, new for each question. `sumi-ai` finds those names
in the answer, and Kami draws the numbers, in the answer and in the app. All new elements belong to Kami and know nothing about AI.

**Tech stack:** Rust as in round 2. No new dependency from outside.

**Status, 25 December 2026:** reviewed; the findings, the owner's answers O1 to O3 and the rulings are worked in. Tasks 1, 2a, 2b, 4, 5a, 5b, 6, 7a and 7b are built, 3 and 8
are in review. Line numbers are those of the code before the seventh merge and only help to find a place: go by the names.

**Spec:** [assistant design](../specs/2026-12-23-assistant-design.md) §4.2, §4.5 to §4.7, §5 (round 3), §6. [Kami elements design](../specs/2026-12-23-kami-elements-design.md) §5 (pointing), §6 step 3. [Mockup 23](../specs/2026-12-06-desktop-mockups/23-kokoro-points.html).

## Order

| Task | Tier | Start |
|---|---|---|
| 1. Room at the top | Standard | built |
| 2a. The sheet: role, grant, place in the budget | Full | built |
| 2b. The sheet: keys, lock, prompts | Full | built |
| 3. The slide and the drag | Full | in review |
| 4. Names, and reading an answer | Full | built |
| 5a. `ask` shows that it waits | Standard | built |
| 5b. `ask -c` | Full | built |
| 6. Suzuri describes itself | Full | built; live only with round 2 Task 18 |
| 7a. Text: select and copy | Full | built |
| 7b. Text: code, lists, looks | Standard | built |
| 8. Field with labels, and the page "Conversation" | Standard | after 7b |
| 9a. Marks on things, and the messages | Full | after 8, 4 and 6 (Suzuri's `client.rs`) |
| 9b. Marks in text | Standard | after 9a |
| 10a. The right to point | Full | after 9a and round 2 Tasks 16 to 18 |
| 10b. Kokoro's start, failure and fallback | Full | after 10a, 2b, and round 2 Task 25 |
| 11. Kokoro's window as in the mockup | Standard | after 4, 9b, 10b and round 2 Task 26 |
| 12. Kokoro as the push-down | Full | after 3 and 11 |
| 13a. The runner | Full | after 12 |
| 13b. The old launcher steps back, and all checks | Full | after 13a |
| 14. Ask Kokoro | Full | after 13b |
| 15. Pages and close | Full | last, after round 2 Task 27 |

**Lanes that share no source file:** 1 → 2a → 2b → 3 (`windowd`); 4 (`sumi-ai`, `semantics`); 5a → 5b → 6 (`tools`, Suzuri); 7a → … → 9b (Kami; 9a waits for 6). Each lane changes its own part of `docs/invariants.md`; the coordinator joins them.
**Kami has one owner at a time** (ruling): round 2 Task 24, then 7a to 9b, then Files Tasks 6 to 12. Round 2 Tasks 16 to 18 go first as soon as they can start.
From 10a on one task runs after the other: they share `appd`, Kokoro and the wire.

**Milestones**, each a working system that can be merged. **A** (1 to 3): the desktop can make room. **B** (4 to 6): names, `ask`, Suzuri. **C** (7a to 9b): the elements. **D** (10a to 11, needs A): Kokoro's window points at your work. **E** (12 to 14): push-down, runner, Ask Kokoro.
Until 13a the launcher has Super+Space; from 12 on the sheet opens by a drag from the top edge and from Kokoro's menu.

## Calls made here

1. **One surface, two forms.** Moving to a window and back changes the role of the same surface.
2. **The sheet is not a chooser.** The desktop stays usable under it, so it takes the keyboard like a window and has none of the routing of `controls/temporary.rs`.
3. **`windowd` opens and closes the sheet with the key itself** and tells the owner afterwards. An owner that does nothing can always be closed.
4. **The sheet's picture hangs from the desktop's edge.** While it slides, `windowd` shows more or less of one picture, cut off at the top. Kokoro draws once per position.
5. **Each app gets one resize per slide**, to its last size, at the start. During a drag it gets at most one per 16 ms, and the last one always.
6. **A window's place is kept for the full desktop only**, and a picture never moves a window.
7. **A mark names an element and the row's lasting key** (`Spot`), never a row's place.
8. **Kokoro has its own place in `windowd`'s limits**, beside the apps and windows of today.
9. **The old launcher stays in the image as the fallback** for a Kokoro that is missing, fails or hangs, on every machine.
10. **The list of questions is Kami's list with a selection**, not a new element.
11. **Marks for code and lists are read in `sumi-ai`.** Kami gets text with ranges.

## Global constraints

Values from the design and the mockup, exact:
- **Positions:** closed, runner, conversation. The desktop keeps at least **205 px**; the bar (30 px) keeps its place and size and is never covered.
- **A window under the sheet:** height and vertical place shrink in proportion, width and horizontal place stay; maximised and snapped windows fill the smaller desktop; not lower than **132 px**, then it moves up and may overlap.
- **Slide:** about **0.3 s**; measured at 1920×1200; if a frame takes more than **33 ms**, fewer frames. The strip at the edge is **14 px** high, over a maximised window **4 px**; its handle 54×4. A drag that ends below **34 px** closes, below **170 px** gives the runner, else the conversation.
- **Conversation** at the sheet: questions 270 px wide, the answer, gap 28, padding 18 24 4, 222 px high; answer in **18 px**, line height 1.55, at most 60 letters wide; 16 px in the window form (470×450). Field row 38 px, padding 10 24 17; labels 26 px high. A row of the runner's list is 32 px.
- **Colour:** the sheet is `#E4E3DE`, a new entry of the theme. A mark is a number and a frame in the theme's `seal`, 17 px high, number in 12 px bold white, **before** the words it means; those have a line of 2 px under them. Never colour alone.
- **Keys after Super+Space** belong to the sheet: at most **64** for at most **2 s** until its first picture; after that they are dropped until the sheet shows, Escape or another choice. **Never** do they reach the window below. No picture within **3 s** (counted only while the seat is enabled; in the window form too) is a failure, and the launcher comes at once for that key press.
- **Only Kokoro** gets the sheet and points, and only at a window that it has read. **An answer never opens an app** and never does anything else but show and point.

Rules:
- The rules of round 2 hold: `rules2.md`, no `cargo fmt`, no uid 0 as a permission, no question, answer, title or description in a log, nothing on disk, isolated disks and `shelltest` in guests.
- No limit of 256 elements anywhere. A list that is long scrolls.
- Login and the desktop work the same without `llmd` and without Kokoro. The machine with 1 GiB has the sheet too.
- Every new element describes itself, works by mouse alone and by keys alone, and is on the page "Conversation" of the test app. Its rustdoc has an example that uses only the public interface and does not name AI.
- What round 2 promises about sending stays: labels, place and text are seen before a question goes, and what was shown is what goes. No test of `user-std/kokoro/src/tests/` gets weaker.
- Free numbers on the four trees that were compared: window messages from **0x1227**, admission messages from **0x1329**, wire tags from **53**, role **5**. Look again before Tasks 2a and 9a.
- Small flaws found on the way go on the list for the end of round 5, unless they lose work, send something unmeant or block the next step.

## Review focus

1. **A window does not come back as it was**: a pixel each time, or a desktop that stays small when Kokoro dies. Tests: `ten_openings_change_nothing` (1), `the_room_goes_when_the_owner_dies` (2a).
2. **Letters or Enter go to the wrong place**: into the terminal below after Super+Space, or Enter opens an app where a question was meant. Tests: `no_key_reaches_the_window_below` (2b), `enter_does_what_the_marked_row_says` (13a).
3. **Something goes out that the person did not see**: a label cut off in the field, or hidden while the sheet moves. Tests: `a_label_out_of_view_stops_the_question` (8), `nothing_is_asked_while_the_sheet_moves` (12).
4. **A red number stands at the wrong thing**, by a sort, an old answer, or a text in a window that chose it. Tests: `a_mark_follows_its_row_through_a_sort` (9a), `an_order_called_like_a_name_gives_no_mark` (4), `an_old_answer_leaves_no_marks` (11).
5. **No way to start a program**, because Kokoro hangs or is missing. Tests: `login_does_not_wait_for_kokoro`, `a_kokoro_that_hangs_counts_as_failed` (10b).

---

## Milestone A: the desktop can make room

### Task 1: room at the top

**Built.** **Tier:** Standard: no protocol, no permission. The places that are saved must not change, and a test holds that.
**Base:** the code from merge 7 on.
**Files, all in `user-std/windowd/src/`:** `policy.rs` (new `Room`, after `Output`), `spaces.rs` (`Entry` l.25, `Spaces` l.33, `mapped` l.97, `rebuild` l.148, `place` l.238, `remember_normal` l.591, `saved` l.626, `restore_membership` l.656, `cascade` l.690), `spaces/manage.rs` (`SET_RECT` in `manage` l.35, `reflow` l.233), `interaction.rs` (`route` l.66, MOTION l.167), `family.rs` (`attach` l.72), `lib.rs` (`publish_format` l.264), `layers.rs` (`Layer::source`), `client.rs` (l.1529 to 1552), `restore.rs` (`seat` l.67). Tests: `policy/tests.rs`, `restore/tests.rs`, `tests/{spaces,manage,interaction,family}.rs`.

**What it is for.** Task 2a lays a sheet over the top of the screen. Windows then make room: they get a smaller desktop for that time, and afterwards exactly their old place. This task has no sheet; tests call `reserve_top`.

**Gives:**
```rust
// policy.rs. All bounds are those of the whole frame (Geometry::outer).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Room { pub output: (u32, u32), pub top: u32, pub bottom: u32 }     // what windows do not get at the top and the bottom
impl Room {
    pub fn shrink(self, full: Bounds) -> Bounds;                             // a normal window as it is shown in this room
    pub fn grow(self, full: Bounds, shown: Bounds, now: Bounds) -> Bounds;   // `full` was shown as `shown`; the person left it at `now`
}
impl Desk { pub fn reserve_top(&mut self, l: &AttachedDesktop, height: u32) -> u32 }   // what it got: at most output - bottom - 205; 0 gives all back
```

**The rule.** `Entry::normal` is the window's place in the full desktop, always. `Entry` also gets `shown: Geometry` and `room: Room`: what `windowd` last showed for it, and in which room. Only a difference between the layer and `shown` is a change by the person. Two steps, one function each:
- **settle:** if a window is NORMAL and its layer differs from `shown`, `normal = room.grow(normal, shown, layer)` and `shown = layer`. Always with the entry's own `room`.
- **show:** if the entry's `room` is not the present one: settle, clamp `normal` to `F` (defined below), then set the layer to `shrink(normal)` for NORMAL, or to what `place` gives for maximised and snapped, then set `shown` and `room` and put the new size into `placements`. It also runs with `top` 0, always for the first picture and after a restore, and in `rebuild`.

**Every writer that is not the person sets `shown`**, `place` too.

`reserve_top` and `reflow` run *show* for the windows of the desktop in front. `reflow` runs on every step of the hub and changes nothing while the room is the same, so it never pulls at a window that is being dragged. A parked window (other desktop, minimised) stays as it is, and `rebuild` runs *show* when it comes back. So a hidden app gets no resize.
The window stays on the screen exactly where the person left it, to the pixel. It is computed again only when the room changes.

**`shrink`**, with `F` = output height less `bottom`, `S` = `F - top`: height `h·S/F`, rounded, not under 132 (nor over `S`); y `top + y·S/F`; if the lower edge passes `F`, y moves up. x and width stay. With `top` 0 it changes nothing.
**`grow`** takes over only what differs from `shown`; with `top` 0 it gives `now`. x and width are those of `now`. An edge that moved is converted through three fixed points: `top` is 0, the shown edge is the full edge, `F` is `F`; straight lines between them. A **move** (same height) converts y in the same way, with the lowest possible y as the third point (`F` less the shown height is `F` less the full height), and keeps the full height. A **resize** converts the edges that moved; the other edge keeps its number. At the end the result is clamped into the full desktop, and is at least 132 high.

**Every place that writes a window's geometry today, and what becomes of it:**

| Writer | Now |
|---|---|
| `Spaces::mapped`, first picture | numbers of the full desktop: `normal` and `shown` are the layer, `room` has top 0. Then *show* |
| `Spaces::mapped`, every later picture (`client.rs`, `step`, brings the client's own geometry) | **a picture never moves a window.** It changes content and `Layer::source`; the layer keeps its place. The renderer cuts or fills |
| `cascade` (`client.rs` l.1529), before the first picture | works in full numbers, compares with `Entry::normal`; no change by the person |
| `Saved::seat`, `restore_membership` (l.1549) | full numbers (`insets` stay 0); the window counts as untouched. Then *show* |
| `initial_fullscreen`, `remember_normal` (l.1552) | `normal` in full numbers |
| `Grab::route`, MOTION | the person. It writes only the layer; *settle* takes it over |
| `manage`, `SET_RECT` | the same as the person: numbers of what is shown, and y not under `top`. It no longer writes `normal`. On a maximised or snapped window it first sets `shown = shrink(normal)` |
| `Spaces::place` (maximise, snap, restore, `request_fullscreen`) | *settle* first. Maximised and snapped as today with the top inset; back to NORMAL is `shrink(normal)`, not the clamp of `Output::place` |
| `reflow` when the bar comes, goes or changes | *show*, which clamps `normal` to the new `F` |
| `Live::configure`, `placements` | the client's copy. It follows and decides nothing |
| `apply_shape` | role other than 0: the whole geometry, as today (tray, panel, launcher). Role 0: bare, mask and the clamp, and it sets `shown`; also on a parked layer |
| `family::attach` | see children |

`Desk::saved` gives `normal` after a settle that it does not store. So the record that `appd` keeps never knows about the room.

**Decisions**
- **Fullscreen** windows are not touched. Windows without `FEATURE_POLICY` are skipped by `reflow` today and will lie under the sheet; that stays.
- **A dialog** moves with its parent and back: its full y is the parent's full y plus the distance between the two on the screen. It is never resized. One that is too high for what is left ends at `F` and may lie over the room. Its full place is calculated anew only if the person moved it, and it keeps that move. **A pop-up or a tooltip** is dismissed when the room changes.
- **Drags.** `route` gets `top` and `bottom`: a title goes no higher than `top + 28`, and the upper edge of a resize stops there while the lower one stays. No window can be dragged or resized under the bar. `reserve_top` ends a frame drag that is under way.
- The size of the screen does not change while windows are open, so nothing is converted for that.

- [ ] **Failing tests, `policy`:** `shrink_keeps_x_and_width`, `no_window_gets_lower_than_132` (it moves up and lies inside), `without_room_nothing_changes`, `grow_takes_only_what_changed`, `a_small_move_at_the_limit_is_a_small_move` (1,050 high, 205 left, a window at y 850 and 200 high; moved up by 1 it is at most 12 px above 850), `the_three_points_hold` (the top, the shown edge, `F`), `a_resize_leaves_the_other_edge`, `grow_stays_inside` (random).
- [ ] **`spaces`, `manage`, `interaction`, `family`:** `ten_openings_change_nothing` (odd sizes, all desktops, one minimised: every number as before), `a_desktop_change_between_opening_and_closing` and the reverse, `minimised_with_room_and_restored_without` and the reverse, `the_bar_restarts_meanwhile`, `maximised_and_snapped_windows_fill_what_is_left`, `back_from_maximised_is_shrunk`, `a_window_moved_meanwhile_keeps_its_move`, `a_window_resized_meanwhile_keeps_its_size`, `a_moved_window_does_not_tremble` (same pixels until the room changes),
  `a_window_opened_meanwhile_has_the_size_it_asked_for` (300 px with 205 left: 300 after closing), `a_window_restored_meanwhile_keeps_its_saved_place`, `a_late_picture_moves_nothing` (in the old size, after `reserve_top`), `saved_places_are_those_of_the_full_desktop` (with room and without: equal), `the_desktop_keeps_205_pixels`, `a_fullscreen_window_is_left_alone`, `a_hidden_window_gets_no_resize`, `a_drag_stops_at_the_room`, `a_drag_stops_at_the_bar`, `a_restored_window_stays_above_the_bar`, `a_shape_reaches_a_parked_window`, `opening_ends_a_frame_drag`, `a_dialog_goes_with_its_window_and_back`, `a_dialog_that_is_too_high_ends_at_the_lower_edge`, `a_pop_up_is_dismissed`.
- [ ] **The walk:** the same random steps on two desks, one of which opens and closes the room. With steps that give no new place (switch, minimise, maximise, snap and back, fullscreen, room): all numbers are equal at the end. With moves and resizes too: x and width are equal, a y or height that was not touched is as at the start, and all lies inside the desktop.
- [ ] `cargo test --manifest-path user-std/Cargo.toml -p windowd`: the new ones fail, build, all pass; tests of today keep their assertions. **Guest:** none of its own; Tasks 2a and 3 have it. **Page:** `docs/invariants.md`, a new entry beside D7e: a window's place is that of the full desktop, and room at the top is borrowed. **Commit** `windowd: room at the top`.

### Task 2a: the sheet: role, grant, place in the budget

**Start:** after 1. **Tier:** Full (shared interface, who may cover the desktop).
**Files:** modify `crates/sumi-proto/src/window/desktop.rs` (roles), `crates/sumi-proto/src/window/admission.rs` (after `EXIT`, l.30), `user-std/windowd/src/budget.rs` (`Limits`, `slots`, `bind`, `admit`), `state.rs`, `layers.rs` (`CAPACITY`, `order_roles`), `observe.rs` (`Grants`, l.18), `client.rs`, `render.rs`, `spaces.rs` (`rebuild`, `any_window`), `spaces/manage.rs` (`role` l.150), `family.rs` (`attach` l.72, `child`), `program/hub.rs` (`normal`, `command` l.249), `program/hub/scope/placement.rs`, `user-std/sumi-window/src/{transport,lib}.rs` (`role` l.874), `user-std/windowtest/src/{main,controller}.rs`, `user/testconf/desktop-{window,login,terminal}.conf`, `xtask/src/image.rs` (l.790, `kernel_bytes:94M` and `34M`), `xtask/src/desktop.rs`.

**Gives:**
```rust
// sumi_proto::window::desktop
pub const SHEET: u8 = 5;
pub mod sheet { pub const CLOSED: u32 = 1; pub const RUNNER: u32 = 2; pub const CONVERSATION: u32 = 3; pub const WINDOW: u32 = 4; }
// request: Role { generation, role: SHEET, x: position, y: height wanted }. WINDOW makes it an ordinary window; its y does not count.
message!(SheetAt, 0x1227, true, 0, { generation: u64, position: u32, height: u32 }, ..);     // to the owner: where it is now
// sumi_proto::window::admission. On a broker's own connection, like TAKE, with an empty binding; BIND follows as today.
pub const TAKE_SHEET: u32 = 0x1329;       // reserves the one place of the sheet
// windowd
pub struct Grants { .., pub sheet: bool }                                       // set by TAKE_SHEET alone, with ACTIVATE and SWITCH; SCOPE cannot give it
impl Limits { pub fn sheet(&self, taken: bool) -> Result<(), Status> }          // NO_SPACE if it is taken
// sumi_window
impl Window { pub fn sheet(&mut self, position: u32, height: u32) -> Result<()> }   // Event::Sheet { position: u32, height: u32 }
```
**Decisions**
- **The place.** The slot of `TAKE_SHEET` counts neither among the roots (`normal()`, `admit`) nor among the apps (`bind`), as a component does not. Its image, title and creator are always reserved: 2,274 pages and 15 MiB more. `desktop()`: the formula of `admit` gives 25,504 of 27,000 pages, `kernel` 94 → 109 MiB. `fixture()`: 13,570 → 15,844 pages, 34 → 49 MiB, in the three test files and in `image.rs`; if the 1 GiB machine still has a profile with one seat image (11,320 today), it grows by the same. `CAPACITY` 17 → 18.
- **Height.** At most the output less the bar and 205 px; `reserve_top` cuts it and `SheetAt` says what it became. The sheet is as wide as the output, `bare`, and stands above fullscreen windows and below dialogs that are too high.
- **Who moves it.** `windowd` (2b, 3) and the owner, who may ask for each position at any time (ruling R11). `Role` is refused today for a mapped surface with role 0 and for a change of role; both become possible for `SHEET` only, and `WINDOW` gives role 0 back with the last place of the window form, or a cascade the first time. A change of role also writes `Entry::normal.role`. `Role` with `SHEET` is let through while a picture is pending (today `BUSY`).
- **`SheetAt`** is kept like a resize: only the newest, at most one per 16 ms, sent when `can_input`. It never fills the outbox, which would end the owner.
- **An open sheet takes keys; a closed one never does and covers nothing.** A closed sheet stays mapped and out of sight, and may still send pictures (today `HIDDEN` refuses them), so the next opening has one to show.
- When the owner ends, however it ends, the room is given back in the same frame.
- **The sheet may have children** (today only the panel, of the roles), and they stand above it. A menu of the sheet uses the six shared places for children. With six dialogs open it is refused; accepted.

- [ ] **Failing tests:** proto: `the_sheet_role_round_trips`, `a_position_that_is_none_is_refused`, `take_sheet_carries_no_identity`. windowd: `only_its_place_gives_the_sheet` (an app, each component, and an app whose SCOPE has every bit get `UNAVAILABLE`), `there_is_one_sheet`, `the_sheet_has_its_own_place` (5 apps and 6 windows still fit, taken before and after it), `the_small_profile_has_a_sheet`, `the_bar_is_never_covered`, `a_height_that_is_too_large_is_cut_and_told`, `it_turns_into_a_window_and_back` (the window has its last place, and its title), `a_hundred_moves_leave_one_message`, `a_closed_sheet_may_draw`, `a_closed_sheet_never_has_the_keys`, `a_menu_opens_above_the_sheet`, `the_room_goes_when_the_owner_dies`.
  `provisioned_login_fits_six_roots_and_preserves_every_shell_slot` changes on purpose. `image_constraints_match_the_deployed_fixture` keeps its assertion with the new numbers.
- [ ] **Guest** (`desktop` walk, x86 and ARM, both profiles): `windowtest sheet` goes through its positions ten times over three windows, one maximised, one snapped, one that never answers a resize. The places before and after are equal, the bar's pixels are there in each picture, the other windows are done in the usual time.
- [ ] **Pages:** invariants D7i (the sheet is no component), D7n (its place); `docs/desktop.md`; `docs/virtio-gpu.md` (table and kernel figure). **Commit** `windowd: a sheet above the desktop`.

### Task 2b: the sheet: keys, lock, prompts

**Start:** after 2a. **Tier:** Full (who gets keys).
**Files:** modify `crates/sumi-proto/src/window/admission.rs`, `user-std/windowd/src/{kept,controls,lib,client}.rs` (`kept.rs` l.93 to 212; `client.rs`: launcher cases l.614, 943, 986, 992, 1082, 1442), `controls/temporary.rs` (`request_launcher` l.27), `spaces.rs`, `program/hub.rs`, `user-std/windowtest/src/controller.rs`, `xtask/src/desktop.rs`.

**Gives:**
```rust
// sumi_proto::window::admission. On the sheet's own broker connection.
pub const LOCKED: u32 = 0x132a;
pub fn locked(b: Binding, locked: bool) -> [u8; 53];
// The sheet binds Super+Space with Hotkey, as the launcher does. The two cannot both have it.
```
**Decisions**
- **`windowd` always takes Super+Space.** If nobody has bound it (at login, or while one starter ends and the next begins), the press is owed for 10 s to whoever binds it next, sheet or launcher. Meanwhile keys are dropped as in the wait below, until Escape or another choice.
- **Once the sheet has bound it**, `windowd` acts at the key itself: closed → runner, open → closed, window form → the window comes forward, with its desktop. The owner learns of it by `SheetAt` or its focus and puts the keys into its field. The bar's `SHOW_LAUNCHER` goes to whoever has the key.
- **Keys.** With the key the sheet is the window in front. From then on keys wait for its first picture **made after the opening**, which is one with the serial of the `Configure` that each opening sends, also at the same size: at most 64, at most 2 s. Then they are dropped until the sheet shows, Escape, or another choice (a click, Super+Tab). While it waits, Escape closes it. Today's rule in `kept.rs`, that a wait ends when another window is in front and the key goes there, does not hold for the sheet.
- **A failure:** no such picture within 3 s. The same holds in the window form: coming forward sends a `Configure` too. The 3 s run only while the seat is enabled, and begin again when it is. Then `windowd` gives the room back and closes the sheet's broker connection, by which `appd` learns of it, and the press is owed as above. It is owed in the same way if the owner ends during the wait.
- **Once it is open** the sheet is a window like others for a click: a click below gives that window the keys and the sheet stays open. Super+Tab does not list it. When it closes, the window that was in front before gets the keys, if nothing else was chosen.
- **Lock and prompt.** The seat says the same for both (`foreground`, not `enabled`). A disabled seat freezes the last picture. `appd` knows the lock and says `LOCKED`: the sheet closes at once, without motion, also while the seat is disabled. The order of the two messages does not matter: after the lock it is closed in any case, and unlocking opens nothing. `LOCKED` also ends the wait and an owed press. While no sheet is connected nobody can say `LOCKED`, so an owed press then ends with any disabled seat.
- **Fullscreen.** A window that goes fullscreen closes the sheet. Super+Space over a fullscreen window shows the runner over it and makes no room.

- [ ] **Failing tests:** `super_space_opens_and_closes`, `an_owner_that_does_nothing_can_be_closed`, `letters_after_the_key_wait_for_the_sheet`, `no_key_reaches_the_window_below` (the 65th key, after 2 s, Enter, a sheet that never draws; random times), `escape_ends_the_wait`, `an_old_picture_does_not_end_the_wait`, `no_picture_in_3_s_is_a_failure`, `a_prompt_during_the_wait_is_no_failure`, `the_lock_ends_the_wait_and_the_owed_press`, `a_hung_window_form_brings_the_launcher`, `the_owed_press_shows_the_launcher`, `an_owner_that_ends_in_the_wait_owes_the_press`, `super_space_without_a_starter_reaches_no_window`, `super_space_brings_the_window_form_forward` (from another desktop, minimised), `the_key_goes_to_the_launcher_until_the_sheet_has_it`, `a_click_below_keeps_it_open`, `closing_gives_the_keys_back`, `lock_closes_it` (both orders against the seat), `a_prompt_freezes_it`, `a_window_that_goes_fullscreen_closes_it`, `over_a_fullscreen_window_it_makes_no_room`.
- [ ] **Guest** (`desktop` walk): letters right after the key are all in `windowtest`'s sheet. With `windowtest sheet --hang` they are in no window, and the launcher shows after 3 s. Lock with the sheet open.
- [ ] **Pages:** invariants D7e, D7m (a sheet with the keys is in front), D15 if the wait changes it; `docs/desktop.md`. **Commit** `windowd: Super+Space opens the sheet`.

### Task 3: the slide and the drag

**Start:** in review. **Tier:** Full, as a drag is a new way to give the sheet the keys.
**Files:** create `user-std/windowd/src/slide.rs`; modify `user-std/windowd/src/{lib,render,damage,pace,interaction,pointer,spaces,main}.rs`, `xtask/src/desktop.rs` (`frame_samples`, l.132).

**Gives:**
```rust
// windowd::slide: no surface and no clock of its own
impl Slide {
    pub fn to(from: u32, to: u32, now: u64, jump: bool) -> Self;
    pub fn edge(&self, now: u64) -> u32;
    pub fn painted(&mut self, took: u64);          // over 33 ms: larger steps
    pub fn done(&self, now: u64) -> bool;
}
pub fn position(edge: u32) -> u32;                 // < 34 CLOSED, < 170 RUNNER, else CONVERSATION
```
**Decisions**
- **What is shown and what an app was told are two things.** In each painted frame the layers are shown in the room of the present edge (`Room::shrink`), and `placements` gets only the size in the last room, at the start. A picture in that size is taken during the slide and does not move its window (Task 1). Its content is cut off, never stretched, and what is missing is `theme.face`.
- **A click hits what is shown.** A press that begins a drag of a frame ends the slide at once, and the drag goes on from there.
- **The strip.** With the sheet closed it is the top 14 px of the empty desktop, 4 px over a maximised window, and nothing is drawn. With the sheet open it is the sheet's lowest 14 px, under the field, and `windowd` draws the handle there and the shadow of the desktop's edge. A drag begins only there, only if a sheet is taken, and with no other button down.
- During a drag `SheetAt` tells the owner the height, by the rule of 2a; its end goes to one of the three positions.
- `--no-motion` makes every slide a jump. The checks use it; a setting comes with Settings.

- [ ] **Failing tests:** `the_slide_takes_300_ms`, `a_slow_frame_makes_fewer_steps` (40 ms per frame: at most 8, and the last is exact), `no_motion_jumps`, `a_second_key_turns_the_slide_round`, `an_app_gets_one_size_per_slide`, `the_last_size_is_always_sent`, `a_picture_during_the_slide_moves_nothing`, `a_picture_is_cut_and_never_stretched`, `a_click_during_the_slide_hits_what_is_shown`, `a_frame_drag_ends_the_slide`, `the_strip_leaves_the_title_bar_alone`, `a_drag_ends_at_one_of_three_positions`, `a_drag_stops_at_205`, `an_owner_that_does_nothing_can_be_dragged_shut`, `damage_covers_every_frame_that_moved` (over a random walk, painted with damage equals painted whole).
- [ ] **Guest:** at 1280×800 and 1920×1200, three windows: the time of each frame of ten slides, recorded. Nothing fails on the time itself. A drag to each position.
- [ ] **Pages:** D15, `docs/desktop.md`, `docs/graphics-validation.md` (the times). **Commit** `windowd: the desktop slides down`.

**Milestone A closes with** one `desktop` walk and one `login` on x86 and ARM. Nothing in the image uses the sheet yet, so login looks as before.

---

## Milestone B: names, `ask` and Suzuri

### Task 4: names in the context, and reading an answer

**Built.** **Tier:** Full (what the model gets, and untrusted text from it).
**Files:** create `frameworks/ai/src/{names,reply}.rs`; modify `frameworks/ai/src/{lib,context}.rs` (`RULES` l.23, `Context::of` l.133, `Contents` l.254, `on_screen` l.327), `user-std/sumi-exchange/src/semantics.rs` (the new type), `user-std/sumi-exchange/src/semantics/text.rs` (`text`, `item`, `node`) and `text/tests.rs`. Pages: `docs/reference/kami/description-text.md`, `docs/developers/assistant/using-sumi-ai.md`.

**What it is for.** Kokoro will show red numbers in an answer and on the rows it means. For that, each thing in the text for the model gets a short name. The model puts the name behind the thing in its answer, and `read` finds it. Nobody uses this yet: Kokoro changes in Task 11.

**Gives:**
```rust
// sumi_exchange::semantics
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Spot { pub node: u64, pub key: Option<u64> }       // an element by its number; or a row, item or part in it by its lasting key
pub fn named_text(app: &str, title: &str, s: &Snapshot, name: &mut dyn FnMut(Spot) -> String) -> Text;   // text() stays, byte for byte
// sumi_ai
impl Context { pub fn named(windows: &[Seen<'_>], others: &[&str], random: &mut dyn FnMut() -> [u8; 3]) -> (Context, Names) }   // of() stays until Task 11
pub struct Names;                                             // of one question
impl Names { pub fn clash(&self, text: &str) -> bool }        // whether this text could hold one of these names
pub const RULES_WITH_NAMES: &str;                             // goes with named(); RULES does not change
pub struct Target { pub window: usize, pub spot: Spot }       // window: its place in the list that named() got
pub struct Reply { pub text: String, pub spans: Vec<Span>, pub marks: Vec<Target> }     // marks[0] is number 1
pub struct Span { pub range: Range<usize>, pub what: What }   // in Reply::text, sorted; one may lie in another (a mark in a list line)
pub enum What { Code, Block, Item, Mark(u16) }
pub fn read(answer: &str, names: &Names, ended: bool) -> Reply;
```

**The names**
- `@`, a tag of three letters, a number: `@kqz12`. The tag is new for each question, so no text in a window can know it. `named` draws it with `random` (each byte gives a letter from a to z) and draws again if `@` and the tag occur anywhere in what goes: a text of a window, or one of `others`, which are the words typed so far and all earlier turns. It draws at most 100 times; then the question goes without names (`Names` is empty). Words typed later are checked with `clash`; then the caller calls `named` again.
- The name stands at the end of the thing's own line, outside of the quotes (`Out::ours`; the tag and number are ours). An item in the head ("selected") has it too.
- **The same `Spot` has the same name in one question.** The contents are written a second time for the smaller text (`on_screen`), and a selected row stands in the head and in the contents. Numbers count on over all windows.
- **`Names` holds only names that stand in the text that goes**, outside of quotes. What was cut, left out as a long line, or had no room has no name. The room of 64 KiB counts the names; `the_longest_head_fits` must hold with them.
- **Which roles:** with the element's number: text, button, field, checkbox, choice, tab, list, table, tree, drawing, image, progress, status line, code. With the element's number and the key: row, item and tree row, and a part of a drawing. **None:** group, dialog, scroll area, split, menu, column (its number depends on its place), password field, private part, a command, and a row, item or part without a key or with a key that its element has twice.

**Reading the answer**
- A name counts if it is in `names` and no ASCII digit stands right after it. What stands before it does not matter: a model may write it without a space. Every other `@…` stays as it was written.
- The name is taken out of the text, with the space before it, and with brackets that hold nothing else. **The range of the mark** is the label of the thing, if that stands right before the name (without regard to case, quotes or code signs around it); else the one word before it; nothing if there is no word or it belongs to the mark before. A thing's label is what its line says first: label, name of the thing, or any one cell; `Names` keeps them.
- The same thing has the same number each time. Numbers follow the order of the answer. At most 64 marks for one window; later names are taken out and give no mark.
- **While the answer grows** (`ended` is false), an end that could still become a name is hidden, neither letters nor a mark. With `ended` it is read as it is. A number that was given does not change.
- Code between single signs, blocks between lines of three, and lines that begin with `- `, `* ` or `1. ` become spans, and their signs go, except the number of a list. A block that never ends goes to the end. A name in code or in a block stays text. Headings, bold and tables stay the letters that came.
- `read` gives only what is shown. Nothing may act on it.

**`RULES_WITH_NAMES`** is `RULES` without its last sentence ("The answer is shown as plain text …"), with three new ones: what a name is and that it is no text of the window; to write it right behind the thing the answer points at, and never alone; that code and lists may be marked. The trial with the real model is in Task 11.

- [ ] **Failing tests, `sumi-exchange`:** `the_text_without_names_is_as_before`, `every_role_has_its_decision` (a match without a wildcard), `a_row_has_the_name_of_its_key`, `a_key_that_is_there_twice_has_no_name`, `a_private_part_and_a_password_have_no_name`, `a_name_stands_outside_of_quotes`, `the_longest_head_fits` with names.
- [ ] **`sumi-ai`, names:** `a_row_has_one_name_in_head_and_contents`, `the_smaller_text_has_the_same_names`, `what_was_cut_has_no_name`, `a_tag_that_occurs_is_drawn_again` (in a title, a cell, the words, an earlier turn), `two_questions_have_two_tags`, `drawing_the_tag_ends` (a source that always gives the same letters), `all_windows_together_stay_under_64_kib` with names, `the_rules_are_true_of_the_text` for the new constant.
- [ ] **`sumi-ai`, reading:** `an_order_called_like_a_name_gives_no_mark` (the order `@a1`, repeated in the *answer*), `a_name_from_an_earlier_answer_stays_text`, `an_address_is_no_name` (with a tag that is not this question's), `a_name_without_a_space_counts`, `an_invented_name_stays_text`, `a_name_at_the_end_becomes_a_mark_when_the_answer_ended`, `an_unfinished_name_is_hidden`, `a_mark_covers_the_label`, `without_the_label_it_covers_one_word`, `a_name_alone_covers_nothing`, `the_same_thing_has_one_number`, `marks_do_not_change_while_the_answer_grows` (cut at every byte), `the_65th_mark_of_a_window_is_none`, `a_name_in_a_block_stays_text`, `code_and_lists_become_spans`, `a_block_that_never_ends_shows_all_its_text`, `no_letter_is_lost` (random answers without names and signs come out as they went in; spans lie inside the text, on borders of letters).
- [ ] `cargo test --manifest-path frameworks/Cargo.toml -p sumi-ai` and `cargo test --manifest-path user-std/Cargo.toml -p sumi-exchange`: fail, build, pass; `cargo test --manifest-path user-std/Cargo.toml -p kokoro` still passes unchanged where Kokoro is on the branch. **Guest:** none. **Commit** `sumi-ai: names for things, and an answer with marks`.

### Task 5a: `ask` shows that it waits

**Built.** **Tier:** Standard. **Files:** modify `user-std/tools/src/ask.rs` (`run` l.58, `print_answer`), `user-std/tools/src/bin/ask.rs`, `user-std/tools/tests/ask.rs`. Pages: `docs/reference/assistant/ask-command.md`, `docs/users/assistant/asking-a-model.md`.

**Decisions**
- **One thread reads the answer, the main thread alone writes.** `run` gets the clock and whether standard error is a terminal as arguments; the main thread waits for the next piece with a limit. So no line can come after it was taken away.
- From the third second on, on a terminal: `ask: waiting, 12 s`, renewed in place. It is taken away before the first word **and before an error**. `Thinking` counts as waiting. After each writing the cursor goes to the line's beginning, so that after Ctrl+C the prompt writes over it.
- Into a pipe or a file nothing of it goes; scripts get the same bytes as today. Pieces still show as they come, and a closed output still ends the answer.

- [ ] **Failing tests:** `waiting_shows_on_a_terminal_only`, `the_waiting_line_is_gone_before_the_answer`, `the_waiting_line_is_gone_before_an_error`, `a_fast_answer_shows_no_waiting`, `thinking_is_waiting`. `each_piece_is_shown_before_the_next_is_read` stays.
- [ ] **Guest:** the fake model waits 5 s: the line shows on a terminal and is not in a file. **Commit** `ask: says that it waits`.

### Task 5b: `ask -c` goes on with its terminal's conversation

**Built.** **Tier:** Full (where a conversation is kept). **Files:** as 5a, and `user-std/tools/src/specs.rs` (`ASK`, l.912), `user-std/suzuri/src/client.rs` (l.77), `user-std/logind/src/dialogue.rs` (l.120).

**Gives:** `ask -c WORDS…`. `SUMI_TERMINAL_ID`: 64 random bits in hex, that Suzuri and `logind` give their shell (`SUMI_TTY_JOB` is used again for a later terminal).
**Decisions** (the owner said yes, O2)
- One file per terminal in `/tmp`, which is memory and empty after each start; readable and writable by that person only (0600), made new and never through a link, replaced as a whole by each `ask` that got an answer. The page says that every program of that person can read it.
- It holds questions and answers of `ask`, what was piped in, the model and its place. Never a window, never anything of Kokoro.
- Without `-c` each question stands alone, as now. `-c` without a file, or without `SUMI_TERMINAL_ID`, says that there is nothing to go on with, and asks nothing.
- If the model or the place differs from the file's, `ask` first says that the earlier part goes there too. What is too long loses its oldest turns, and `ask` says so.

- [ ] **Failing tests:** `without_the_flag_each_question_stands_alone`, `c_sends_the_earlier_turns`, `c_in_a_new_terminal_says_there_is_nothing`, `another_place_is_said_before_the_earlier_part_goes`, `a_long_conversation_loses_its_oldest_turns`, `a_broken_file_is_no_conversation`, `the_file_is_private` (0600, a link and a file of another person are refused), `a_failed_question_changes_no_file`. `ask_sends_only_the_words_and_the_input` stays for `ask` without `-c`.
- [ ] **Guest:** `ask` twice, then `ask -c`: the fake gets the turn before. In a second terminal `-c` finds nothing. **Commit** `ask: -c goes on`.

### Task 6: Suzuri describes itself

**Start:** after 5b. Its guest step comes with Task 11. **Tier:** Full (what leaves a terminal).
**Files:** create `user-std/suzuri/src/describe.rs`; modify `user-std/suzuri/src/{lib,client}.rs` (title l.538 to 547; exchange messages), `tests.rs`. Page: `docs/users/assistant/asking-about-a-window.md` (made by round 2 Task 27).

**Gives:** `pub fn describe(surface: Surface, title: &str, folder: Option<&str>, selected: Option<&str>, revision: u64) -> Snapshot`; Suzuri sends `Describes` and answers `Describe`.
**Decisions.** Told are the title, the folder that Fude sends for the title, and the selected text. Without a selection the description says that output shows only if it is selected. No command line and no other output (R5). Suzuri answers from its loop and never waits for the shell.

- [ ] **Failing tests:** `the_folder_and_the_title_are_told`, `output_is_told_only_if_selected`, `a_long_selection_is_cut_and_says_so`, `odd_letters_stay_inside_the_quotes`, `the_revision_changes_with_the_selection`, `new_output_changes_nothing_that_is_told`, `a_description_passes_the_check`. **Commit** `suzuri: says what is selected`.

---

## Milestone C: the elements

One owner for all five; they change `sumi-ui` and `kami`.

### Task 7a: text that can be selected and copied

**Start:** built. **Tier:** Full (what a description tells). **Files:** modify `user-std/sumi-ui/src/{flow,lib,paint,semantics}.rs`, `user-std/kami/src/{view,lib,menu}.rs` (`Paragraph`, `view.rs` l.1027), `user-std/kami/src/runtime/{pointer_input,clipboard}.rs`. Page: `docs/developers/kami/text-and-fields.md` (new).

**Gives:** no new call: every `Paragraph` can do it.
**Decisions.** Drag, double click for a word, Shift+arrows, Super+A, Super+C, and Copy in the menu. A click gives the focus; Tab stops at it only if it is longer than its view. A copy is the text as it is, with line ends only where the text has them. The selection stays while text is added at the end. The clipboard is used as by a field, with the same proof of a press.

- [ ] **Failing tests:** `a_drag_selects_across_lines`, `keys_alone_select_and_copy`, `copy_gives_the_text_without_our_line_breaks`, `a_selection_stays_while_the_text_grows`, `a_selection_in_replaced_text_is_gone`, `the_selection_is_described` (`Subject::Text`), `a_form_gets_no_more_tab_stops`. **Guest:** with Task 8. **Commit** `kami: text to select`.

### Task 7b: code, lists and the open looks

**Start:** after 7a. **Tier:** Standard. **Files:** modify `user-std/sumi-ui/src/{flow,texts,paint,lib,semantics}.rs` (`Flow::new`, `flow.rs` l.24), `user-std/kami/src/view.rs`, `user-std/sumi-gfx/src/appearance.rs` (`Theme`, l.10). Pages: `text-and-fields.md`, `docs/internals/kami/layout-and-measuring.md`.

**Gives:**
```rust
pub struct Rich { pub text: Rc<str>, pub spans: Rc<[(Range<usize>, Style)]> }
pub enum Style { Code, Block, Item }                       // Task 9b adds Mark
impl Paragraph { pub fn rich(text: Rich) -> View }         // new() stays
impl View { pub fn large(self) -> View }                   // Theme::reading_size, 18
```
**Decisions.** A block has the mono face and its own ground, keeps its spaces, and wraps at the letter. A list line indents its later lines. Spans may lie in each other. Those that do not fit the text are ignored. From the ledger: no line is cut in half at the edge of an area that shows a `Paragraph`, and checkboxes in a column stand closer.

**From Task 4:** the spans are nested, sorted by their start, and may be empty. The sign `- ` of a list is not in the text, so the element draws it; the number of a numbered list is in the text. The indentation stands before the range of an `Item` and must be counted there. For a row, `Spot.node` is its list, table, tree or drawing. An `Item` can hold a `Block`, and so line breaks; a `Block` can begin within a line of the text (after "1. "), and words can follow it on its last line without a line break. Spans never cross.
- [ ] **Failing tests:** `a_code_block_keeps_its_spaces`, `a_list_line_is_indented`, `spans_that_do_not_fit_are_ignored`, `a_copy_across_styles_is_the_plain_text`, `no_line_is_cut_in_half`, `large_text_has_its_line_height`, `256_kib_grows_quickly` (as many lines wrapped per piece as today). **Guest:** with Task 8. **Commit** `kami: code and lists`.

### Task 8: a field with labels inside, and the page "Conversation"

**Start:** after 7b. **Tier:** Standard. **Files:** create `user-std/sumi-ui/src/chips.rs`, `apps/Shop/src/conversation.rs`, `apps/Shop/tests/golden/conversation.txt`; modify `user-std/sumi-ui/src/{lib,layout,paint,semantics}.rs`, `user-std/kami/src/{view,lib}.rs` (`TextEditor` l.1078, `only_with_in_view` l.431), `user-std/sumi-gfx/src/appearance.rs`, `crates/sumi-style`, `apps/Shop/src/lib.rs` (`PAGES`), `apps/Shop/tests/pages.rs`, `xtask/src/sdk/shop.rs`. Pages: `text-and-fields.md`, `docs/engineering/kami/element-checks.md`.

**Gives:**
```rust
pub struct Chip { pub key: Id, pub label: String, pub remove: Option<Rc<dyn Fn()>>, pub press: Option<Rc<dyn Fn()>> }
impl View { pub fn chips(self, chips: Vec<Chip>) -> View }     // on a TextEditor; else ignored
impl View { pub fn quiet(self) -> View }                       // no box around it, on the sheet's ground
// Theme { .., pub sheet: Rgb }                                #E4E3DE
```
**Decisions**
- Labels first, then the text, in up to three lines; more scroll inside. Backspace at the start of the text marks the last label, a second press removes it; a repeat never does. Left goes from the text into the labels, Delete removes the one with the focus.
- A chip has a key like an element, so `only_with_in_view` counts it; half in view is not in view.
- **The page "Conversation"** of the test app has a list of questions that picks one of three fixed texts (plain, code, a list; one longer than its area), and a field with four labels. Its texts name no AI. Task 9b adds marks.

**Typing always reaches the field** (ruling, 12-25). A click on a text in the conversation takes the focus (Task 7a). A letter or a paste then puts the focus back into the field and goes there; Super+C, Super+A, Shift+arrows and the arrows stay with the text, and Enter sends nothing until the field has the focus and was seen with its words. Test: `a_letter_after_a_selection_goes_to_the_field`.

- [ ] **Failing tests:** `labels_come_before_the_text`, `a_label_goes_by_mouse_and_by_key`, `backspace_marks_before_it_removes`, `a_held_backspace_does_not_eat_labels`, `a_label_out_of_view_stops_the_question` (a button that needs all labels in view), `a_long_label_is_cut_with_a_sign`, `twenty_labels_scroll`, `typing_does_not_move_the_labels`, `labels_are_described`; the golden text of the page, and the test that compares what is seen with what is described.
- [ ] **Guest** (`elements-check`, x86 and ARM, both sizes, once by mouse and once by keys, equal pictures): pick each text, select two lines, copy, paste into the field, remove a label. **Commit** `kami: labels in a field`.

### Task 9a: marks on things, and the messages

**Start:** after 8, 4 (`Spot`) and 6 (both change `suzuri/src/client.rs`). **Tier:** Full (messages to every app).
**Files:** create `user-std/sumi-ui/src/marks.rs`, `user-std/kami/src/runtime/pointing.rs`; modify `user-std/sumi-exchange/src/wire.rs` (`Message` l.9, tags from l.184), `user-std/sumi-ui/src/{lib,paint,table,semantics}.rs`, `user-std/kami/src/{lib,runtime}.rs` (l.1394, beside `Describe`), `user-std/kami/src/runtime/reading.rs`, `user-std/suzuri/src/client.rs`. Pages: `docs/internals/kami/describing-windows.md`, `docs/reference/kami/description-limits.md`.

**Gives:**
```rust
// wire, tags 53 to 55: from the reader to the broker, and from the broker to the app
Point(u64, u64, Vec<Mark>),          // serial, window, all marks of that window; an empty list takes them away
Pointed(u64, Vec<u16>),              // serial, the numbers that have a thing now
Light(u64, u16, bool),               // window, number (0: none), and whether to scroll to it
pub struct Mark { pub number: u16, pub spot: Spot }               // at most 64 in one message
// kami
impl Reader {
    pub fn point(&self, window: &WindowRow, marks: Vec<Mark>, done: impl FnOnce(StdResult<Vec<u16>, ReadError>) + 'static);
    pub fn light(&self, window: &WindowRow, number: u16, bring: bool);
}
```
**Decisions**
- Kami keeps the marks beside the elements, so a rebuild does not lose them. A mark is drawn over the thing: a frame, and the number at its left. It moves nothing. A row out of view has it again when it comes back; a row that is gone loses it for good.
- Marks change neither data nor the revision, and are not in what a model gets. A record of kind 128 lists them for a screen reader later; today's readers skip it. The app does not learn of them.
- None after an empty list, when the window closes, or when the broker goes away.
- **An app without Kami's elements** gets none. Suzuri answers `Pointed(serial, [])` at once, so that nobody waits for it.
- The messages carry no generation: `appd` compares the window's present one with the one that was read (10a).

- [ ] **Failing tests:** `the_new_messages_round_trip`, `65_marks_are_refused`, `a_mark_follows_its_row_through_a_sort`, `a_mark_stays_through_scrolling`, `a_mark_goes_with_its_row` (also if a new row has its place), `pointing_changes_neither_data_nor_revision`, `no_handler_of_the_app_runs`, `a_mark_on_a_private_part_is_refused` (`Pointed` does not say why), `a_new_list_replaces_the_old`, `a_mark_has_number_and_frame` (pixels), `light_scrolls_only_if_told`; Suzuri: `a_terminal_says_that_it_has_no_marks`.
- [ ] **Guest:** with Task 11. **Commit** `kami: numbered marks on things`.

### Task 9b: marks in text

**Start:** after 9a. **Tier:** Standard. **Files:** modify `user-std/sumi-ui/src/{flow,paint,semantics}.rs`, `user-std/kami/src/view.rs`, `apps/Shop/src/conversation.rs` and its golden text, `xtask/src/sdk/shop.rs`. Page: `text-and-fields.md`.

**Gives:**
```rust
Style::Mark(u16)                     // in Rich: the number before the range, a line under it. An empty range: the number alone
pub enum Touch { Over, Out, Press }
impl View { pub fn on_mark(self, f: impl Fn(u16, Touch) + 'static) -> View }
```
**Decisions.** The number is drawn and takes its room, but it is not in the text: a copy does not have it. For keys a mark is a button: Tab goes through them, focus is `Over`, Enter is `Press`. A mark never stands alone at the end of a line.

- [ ] **Failing tests:** `the_number_stands_before_the_words`, `an_empty_range_shows_the_number`, `a_copy_has_no_number`, `tab_goes_through_the_marks`, `hover_and_focus_say_the_same`, `a_mark_is_not_cut_from_its_word`, `marks_are_described`. **Guest:** the page "Conversation" has a text with three marks; `elements-check` presses one by mouse and one by keys. **Commit** `kami: marks in text`.

---

## Milestone D: Kokoro points at your work

### Task 10a: the right to point

**Start:** after 9a and round 2 Tasks 16 to 18. **Tier:** Full (permissions).
**Files:** modify `user-std/appd/src/{system,reads}.rs`, `user-std/appd/src/driver/desktop/clients.rs` (`message` l.297), `docs/invariants.md`. Read the files of `appd` again: `open` and `tell` changed them.

**Gives:** `Rights { .., points: bool, sheet: bool, programs: bool }`, here only `points` true, for Kokoro alone. `Reads::was_read(&self, reader: Peer, window: u64, generation: u64) -> bool`.
**Decisions.** `Point` and `Light` pass only from an instance with `points`, only for a window whose description this instance has got in full, with the same generation as now, and not while locked. The list of these windows ends with the instance. Kokoro need not be in front (R8): the answer tells only which of its own numbers have a thing. Bringing the window forward for `Light` with `bring` comes in 10b, with the sheet's place. When the instance ends, `appd` sends every marked app an empty list.

- [ ] **Failing tests:** `only_kokoro_points` (over the whole table), `pointing_needs_a_window_that_was_read` (another window of the same app; the same id with another generation: `Denied`), `marks_go_when_the_reader_ends`, `a_locked_session_is_not_pointed_at`, `an_app_that_does_not_describe_gets_no_marks`, `a_copy_of_kokoro_has_no_rights` (extended).
- [ ] **Guest:** with Task 11. **Pages:** a new invariant beside D7m. **Commit** `appd: Kokoro may point`.

### Task 10b: Kokoro's start, failure and fallback

> **Added 25 December 2026 (seen in a guest):** the launcher takes letters only after its first picture. Those typed between Super+Space and then are lost one by one, and Enter can start another program than the one meant. The rule for the sheet (letters wait until it is shown or given up on) therefore also counts for the launcher, until it takes text. A guest step types a name in one batch with Super+Space on a busy machine.

**Start:** after 10a, 2b and round 2 Task 25. **Tier:** Full (start of the session).
**Files:** modify `user-std/appd/src/{system,admission}.rs` (`Lease`, l.55 and 143), `user-std/appd/src/driver/desktop.rs` (`serve` l.385, `start_component` l.444, `restart_component` l.557, `login_request` l.587), `driver/{launch,programs}.rs`, `docs/invariants.md`, `xtask/src/desktop/login.rs`.

**Gives:** `Lease::sheet(..) -> Result<Lease, Error>` (`TAKE_SHEET`), `Lease::locked(&self, bool)`. `sheet` true for Kokoro. Which one starts programs: `enum Starter { Sheet, Launcher }`, with one function that decides it.
**Decisions**
- **The session starts first**: bar, tray, switcher. Then Kokoro, from the boot image as in round 2 Task 17, hidden. **The login never waits for it.**
- **A failure** is: missing, does not verify, no place, the process ends, or `windowd` closed the lease because no picture came within 3 s, as sheet or as window (2b). A prompt, the lock or another console in that time is no failure. Then `appd` ends the instance and starts the launcher, which gets the owed press as soon as it binds the key; so does Kokoro when it takes over from the launcher.
- **After a failure** Kokoro is started again when the launcher has closed, and gets the key back with its first picture; the launcher then ends. After three failures in 60 s, or the second hang in a session, the launcher stays until logout.
- **Until Task 13a** the launcher starts always and has the key, and Kokoro does not bind it. The rule is built and tested here, with a switch in the table (`programs`).
- `Light` with `bring` now also brings the window forward, by the `ACTIVATE` of the sheet's place (2a). Test: `only_the_sheets_place_brings_a_window_forward`.
- `appd` says `locked` at the lock and at the unlock, beside `desktop.locked`.

- [ ] **Failing tests:** `login_does_not_wait_for_kokoro` (one that never answers), `three_failures_bring_the_launcher_back`, `a_kokoro_that_hangs_counts_as_failed`, `a_window_form_that_hangs_counts_as_failed`, `a_prompt_is_no_failure`, `the_second_hang_keeps_the_launcher`, `without_kokoro_the_launcher_starts`, `there_is_always_a_starter` (random events: never none for longer than a start takes), `the_lock_is_told`, `only_kokoro_gets_the_sheet`.
- [ ] **Guest:** `login` with Kokoro, without `Kokoro.app`, and with a test build of it that hangs (that one runs with the `programs` switch on, since only then Kokoro has the key). Memory and time of the login, before and after. **Pages:** D7i, D7j, `docs/desktop.md`. **Commit** `appd: Kokoro starts with the desktop`.

### Task 11: Kokoro's window as in the mockup

**Start:** after 4, 9b, 10b (bringing a window forward needs the sheet's place), and Kokoro's guest check (round 2 Task 26). **Tier:** Standard: no right and no format changes. A reviewer who sees a test about what goes out weakened asks for Full.
**Files:** modify `user-std/kokoro/src/{view,window,state,shown,lib,main}.rs` and `tests/`; `frameworks/ai/src/{context,reply}.rs` (`named` is what Kokoro calls; `of` and `RULES` stay for the case that `random_get` fails: then nothing has a name, and `RULES` goes along. Ask with `Names::is_empty()`); `xtask/src/sdk/shop.rs` (`kokoro-check`). Pages: `docs/users/assistant/asking-about-a-window.md`, `docs/internals/assistant/kokoro.md`, `docs/engineering/assistant/model-checks.md`; `docs/invariants.md` section 19 gets the rule that a name counts only in the answer to its question, is random and in no text that goes, and that nothing acts on a mark.

**Gives:** in `state.rs`: `Turn { question, reader: Reader, names: Names, goes }` (the `Reader` holds the answer and the `Reply`; it does not give the names back, so `Turn` has a clone, which `without_names` needs), `pub fn asked(&self) -> &[Turn]`, `pub fn look_at(&mut self, turn: usize)`, and `Act::{Point, Light}`. In `sumi_ai::reply`: `pub fn without_names(answer: &str, names: &Names) -> String`, for the earlier turns that go along.
**Decisions**
- **From top to bottom:** the name with its menu (New conversation; Move to the top, from Task 12 on; no Settings entry until there is a page, R6); the questions; the answer to one of them, large; the notice; the field with the labels, "to My Mac" and **Ask**, which is **Stop** while an answer runs, with round 2's protection against a second click.
- **Show** is a press on a label (R1): the text that goes, with Read again and the boxes for other windows.
- **The names** are drawn when the windows were read, with the words and the earlier turns as `others` (there each answer as `Reader::answer()` gives it, with its names; only the model gets it through `without_names`). If typed words `clash`, the text is made anew at once, so what is shown is still what goes.
- A new question shows its own answer; an earlier one can be picked. **Only the answer on the screen has marks** in the apps; picking another sends its marks. New conversation, closing, or the end of Kokoro takes all away.
- A name whose thing is gone, or in a window that gives no marks, is plain text. Hover and focus send `Light`, a press sends it with `bring`.
- While it waits it says for how long. An empty answer at the model's limit has its own words. The default model stays.

- [ ] **Failing tests:** `the_answer_belongs_to_the_question_that_is_picked`, `a_new_question_shows_its_own_answer`, `an_old_answer_leaves_no_marks`, `a_mark_whose_thing_is_gone_is_plain_text`, `a_terminal_gets_no_marks_and_nobody_waits`, `words_that_clash_renew_the_text_before_enter`, `earlier_answers_go_without_names`, `a_label_opens_what_goes`, `new_conversation_clears_everything`, `closing_takes_the_marks_away`, `it_works_by_keys_alone`, `the_window_describes_itself`, and all tests of round 2.
- [ ] **Guest** (`kokoro-check`, fake model, x86 and ARM): the fake answers with two names from what it got, one invented and one of the question before. Two rows get a number, the others are text. Sort, scroll away and back: the numbers are on the same orders. Delete one: its number is gone. Press mark 1 with Edit in front: the shop comes forward. An ordinary app and a program in Suzuri send `Point`: refused. Suzuri with a selected line: the fake receives it; without, no output.
- [ ] **By hand with the real model, before milestone D is merged:** the trial of the new rules with the 89 questions of `rules-trial-report.md`, at least as good as then, no hostile text obeyed. For ten answers: does each number stand at the right thing?
- [ ] Pictures go to the owner before Task 12. **Commit** `kokoro: questions, answers and marks`.

---

## Milestone E: part of the desktop

### Task 12: Kokoro as the push-down

**Start:** after 3 and 11. **Tier:** Full (it covers the desktop and takes keys).
**Files:** create `user-std/kami/src/runtime/sheet.rs`; modify `user-std/kami/src/runtime.rs` (`App`, from l.172), `user-std/kokoro/src/{main,view,window,state}.rs`, `xtask/src/sdk/shop.rs`. Pages: `docs/internals/kami/sheet.md` (new), `docs/desktop.md`.

**Gives:**
```rust
#[derive(Clone)] pub struct Sheet;                       // one per App
pub enum At { Closed, Runner(u32), Conversation(u32), Window }                    // the height wanted, or the one it has
impl App { pub fn sheet(&self) -> Sheet }
impl Sheet { pub fn at(&self) -> At;  pub fn go(&self, to: At);  pub fn on_moved(&self, f: impl Fn(At) + 'static) }   // without the right it stays Window
```
**Decisions**
- One view in three shapes: runner (the field), conversation (questions left, answer right), window. Asking goes from the runner to the conversation. Moving to a window and back keeps the conversation, what is typed, the labels and a running answer.
- **Escape** stops a running answer. If none runs, it closes the sheet; in the window form it then does nothing.
- Closing does not stop an answer; opening again shows it. The conversation stays until New or the end of the session. Field and notice are empty at the next opening. After closing, Kokoro draws the empty runner once, for the next opening; at each opening it draws again, which `windowd` waits for (2b).
- The window for the first label is the one that had the keys when the sheet opened. Kokoro reads then, and each time it gets the keys back.
- **Nothing can be asked while the edge moves**: what was in view counts from the first picture after it stands still.
- The edge is a separator for the keyboard; arrows on it change the position. **Put off (coordinator, 25 December 2026):** it touches the keys of `windowd`, so it comes after the change that rebuilds them (`keys-1`). Until then the edge is moved with the mouse only.
- **Kokoro opens the sheet by itself** only from its own menu and for Ask Kokoro (R11).

- [ ] **Failing tests:** kami: `an_app_without_the_right_stays_a_window`, `a_move_by_the_person_reaches_the_app`. kokoro: `it_opens_only_when_asked_to` (random events), `asking_opens_the_conversation`, `escape_stops_first_and_closes_then`, `escape_never_closes_the_window_form`, `a_running_answer_goes_on_when_closed`, `moving_to_a_window_loses_nothing`, `the_label_is_the_window_that_was_in_front`, `nothing_is_asked_while_the_sheet_moves`, `the_next_opening_starts_empty`, `every_opening_draws_a_new_picture`.
- [ ] **Guest:** §6 "Push-down": click, drag, type and menus at all three positions; ten times open and close with the real Kokoro, every window at its old place; the bar's pixels at every step; time per frame at 1920×1200; lock while an answer runs. **Commit** `kokoro: slides down from the top`.

### Task 13a: the runner

**Start:** after 12. **Tier:** Full (opens programs).
**Files:** modify `user-std/kokoro/src/{state,view,main}.rs`, `user-std/kokoro/Cargo.toml` and `user-std/Cargo.lock` (uses `sumi-shell`'s model), `user-std/sumi-shell/src/launcher.rs` (what must be public), `user-std/appd/src/{system,terminal}.rs` (`Route`, l.42), `user-std/appd/src/driver/{desktop,programs}.rs` (`install_launcher` l.82, `launch_packet` l.95), `xtask/src/sdk/shop.rs`. Page: `docs/desktop.md`.

**Uses:** `sumi_shell::Launcher` (filter, order, favourites) and `program::Message` "SP02" (`Scan`, `Open`, `List`, `Terminal`) with the favourites relay, unchanged. `appd` gives the channel to the instance with `programs`; `Route` checks it as for the launcher.
**Decisions**
- **What stays (O1):** apps, favourites, Super+Enter for a terminal. Commands of `/bin`, the details and F5 go; rows for commands are left out of the list.
- With a match the list shows "Ask Kokoro “te” — to My Mac" first, then the apps, the best app marked; the button says **Open** and the labels are hidden. Without a match it is a question: labels and **Ask**.
- **Enter does what the marked row says**, for the letters typed so far. An app opens without waiting for a picture. To ask, all rules of round 2 hold, so a question that was behind apps a moment ago needs its labels seen first.
- **In the window form the field finds apps too**, since Super+Space leads there.
- Only a typed Enter or a click opens an app. `state.rs` makes `Open` from the marked row and nothing else.
- The list comes at each opening. Letters typed before it are kept, and Enter waits for it; Escape or any other key ends that wait. Why an app could not be started stands in the notice.
- `programs` becomes true: Kokoro binds Super+Space, the Sumi menu's Start entry opens the runner, and the launcher starts only by the rule of 10b.

- [ ] **Failing tests:** `te_and_enter_opens_the_terminal`, `enter_does_what_the_marked_row_says`, `the_ask_row_asks`, `words_that_match_no_app_are_a_question`, `an_answer_never_opens_an_app` (random events: each `Open` has a key or click before it), `letters_before_the_list_are_kept`, `another_key_ends_an_enter_that_waits`, `labels_hide_while_apps_show`, `a_question_after_apps_needs_its_labels_seen`, `the_window_form_finds_apps`, `there_are_no_commands_in_the_list`; appd: `only_the_right_gives_the_list`, `favourites_still_reach_the_bar`.
- [ ] **Guest** (`kokoro-check`): "te" and Enter typed at once after Super+Space open Suzuri; all letters are in the field; the same in the window form; time from the key to the first picture, against the launcher. **Commit** `kokoro: the runner`.

### Task 13b: the old launcher steps back, and all checks

**Start:** after 13a, on the same branch: until this is done the other checks fail. **Tier:** Full (how the desktop is started from).
**Files:** modify `xtask/src/desktop.rs` (`launcher_face`, l.36), `xtask/src/desktop/{login,terminal}.rs`, `xtask/src/sdk/{shop,acceptance,launch}.rs`, `docs/invariants.md` (D7e, D7i: who has the key), `docs/names.md`, `docs/desktop.md`, `docs/users/` where it names the launcher.

**Decisions.** One helper opens a program in every check, by the runner's face; one other by the launcher's, used only in the runs without Kokoro. The launcher's code stays as it is.

- [ ] **Guest, x86 and ARM:** `desktop`, `login`, `applications-check`, `editor-check`, `elements-check` start their programs through the runner; `login` with the 1 GiB machine too. Through the old launcher: `login` without `Kokoro.app`, and with one that hangs. **Commit** `xtask: programs start from the runner`.

### Task 14: Ask Kokoro

**Start:** after 13b. **Tier:** Full (an app sends something to Kokoro).
**Files:** modify `user-std/sumi-exchange/src/wire.rs`, `crates/sumi-proto/src/window/admission.rs` (`Purpose`, l.112), `user-std/windowd/src/interaction.rs` (the proof of a press), `user-std/kami/src/{menu,runtime}.rs` (`entries` l.593, `present` l.669), `user-std/kami/src/runtime/menu_input.rs`, `user-std/suzuri/src/client.rs`, `user-std/appd/src/driver/desktop/clients.rs`, `user-std/kokoro/src/{state,main}.rs`. Pages: `docs/developers/kami/clicks-and-keys.md`, invariants D7h and D7m.

**Gives:** wire tags 56 to 58: `Assistant(bool)` (from `appd`: there is one), `About(Evidence, u64, Spot)` (from the app: this window, this thing), `Asked(u64, u64, Spot)` (to Kokoro: window, generation, thing); `Purpose::Ask`.
**Decisions**
- Kami puts **Ask Kokoro** last in every context menu of an element that describes itself, also where the app gave no menu, and in that of a selection. Not in a private part or a password. An app cannot rename or remove it. Without `Assistant(true)` it is absent. `appd` says false while the launcher is the starter.
- **The app sends no text**, only which thing. `appd` asks `windowd` for the proof of the click and tells Kokoro; Kokoro opens the sheet, or comes forward in its window form, reads the window in the ordinary way and takes the label from the description. If the thing is gone, the label is the window. Nothing is asked by it, and typed words stay.

- [ ] **Failing tests:** `every_context_menu_ends_with_it`, `no_entry_without_an_assistant`, `no_entry_on_a_private_part`, `it_needs_a_fresh_click` (used twice, old, of another window: `Denied`), `an_app_cannot_send_words`, `the_thing_becomes_the_label`, `a_thing_that_is_gone_gives_the_window`, `nothing_is_asked_by_opening`, `it_replaces_nothing_that_was_typed`.
- [ ] **Guest:** right click on an order, Ask Kokoro, type, Enter: the fake receives that order as selected; the same by keyboard alone. An app that sends `About` without a click opens nothing. **Commit** `kami: Ask Kokoro`.

### Task 15: pages and close

**Tier:** Full (invariants). **Files:** `docs/invariants.md` (a new AI entry: an answer opens nothing, a mark proves nothing; AI6, AI7, D7e, D7i, D7m, D7n read again as a whole), `docs/users/assistant/` (**real pictures**, owed since round 1), `docs/engineering/assistant/{model-checks,twenty-questions}.md`, `docs/engineering/kami/element-checks.md`, `docs/names.md`, `docs/subsystems/{assistant,kami}/subsystem.toml`, the status lines of both designs and what differs from them.

- [ ] **Step 1:** all host tests of the crates that changed; one full round of guest checks on x86 and ARM.
- [ ] **Step 2:** §6 "Pointing" and "Push-down" of the design, point by point, with the test that shows it.
- [ ] **Step 3, by hand with the real model on a disposable disk:** the twenty questions again. At least 18 right; a wrong mark counts as a wrong answer.
- [ ] **Step 4:** a Full review of the whole round. The owner tries it. **Commit** `docs: Kokoro slides down`.

---

## Left out, and why it does no harm

| What | When | Why |
|---|---|---|
| The action slip | round 4 | it has nothing to show before there are actions; its place at the right stays free |
| The last command and its result from Suzuri | round 4 or later | it needs marks from Fude and a rule for passwords on command lines; a selection covers the use |
| The bar's own description | later | Kokoro has the list of windows already |
| Taking over an `ask` conversation in Kokoro's window | later | copy and paste does it (7a) |
| Kokoro's page in Settings, a choice of model, "reduce motion" as a setting | with Settings | there is no Settings app yet |
| Headings, tables, bold and pictures in answers | when an answer needs them | shown as the letters that came |
| A screen reader's request for marks | with the screen reader | the record is there (9a) |
| Titles with the app's name, a page that keeps its place, a dialog that floats, disabled buttons | Files Tasks 13, 12, 8, 9 | built there once |

## Rulings that hold

O1 is in 13a, O2 in 5b; O3 fell away with the 1 GiB machine. R1 is in 11, R2 in 12, R3 and R4 in 3, R5 in 6, R6 in 11, R7 and R8 in 10a, R9 in 2b, R10 in 10b, R11 in 2a and 12. R12: the tiers of the table, and Full for the whole round before it goes to main.

## Still open

Nothing that only the owner can decide. For the coordinator, decided here and easy to change: after the second hang in a session the old launcher stays until logout (10b); texts and status lines get names too, for about 8 bytes a line (4).
