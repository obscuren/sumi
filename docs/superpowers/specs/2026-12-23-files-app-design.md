# Files, and the Kami elements it needs (design)

Written 2026-12-23, on main at 87e326da. Status: **draft, waiting for the owner's approval.** A fresh
reader checked it once, before the assistant and Kami designs were split from it.
Nothing here is built.
**[decided]** is the owner's, from the talk of 2026-12-23 or the approved desktop design.
**[proposed]** is a call made while writing. Approving this design approves those calls.

Read with: the [local intelligence vision](2026-12-16-sumi-local-intelligence-vision.md), the [desktop design](2026-12-06-desktop-design.md) §8.13 and §9.11, mockups 14 to 17, the
[frameworks design](2026-12-20-sumi-frameworks-design.md), and the `open`/`tell` design
(`2026-12-23-open-tell-design.md`, on branch `claude/open-tell-design`).

## 1. Intent

Files is as easy as the Windows Explorer for someone who just wants their files, and a power tool
underneath. That aim and its feature list are approved in desktop design §8.13. This document says in
which order it is built, what each step rests on, and which parts belong to everyone.

Files comes after the [assistant](2026-12-23-assistant-design.md) and the shared
[Kami elements](2026-12-23-kami-elements-design.md), as the first real app on top of them. [decided] Edit is the only real Kami app today, and
it draws its own text area. A table, a tree or a scroll bar made for Files must serve the next app too.

**Goals**

- Files in nine steps, each usable and each landing on its own. [decided: steps; proposed: these nine]
- Everything in Files that is not about files is a reusable Kami element or behaviour. [decided]
- No fixed limit on how many elements a window may hold. [decided]
- The desktop shows the contents of `~/desktop`, plus disks and Trash. [decided]
- Kami's right-click menu matches mockup 17, for every Kami app. [decided]
- The new parts are the first of Sumi's development framework, and are built to its rules. [decided]
- Every element can say what it is, what is selected and what can be done with it, so that an assistant can
  be added later without changing the apps. [decided: the aim; proposed: §6]

**Not included**

- Previews and thumbnails of file contents, content search, and tabs. The desktop design puts the last
  two under "Later". Previews mean reading untrusted images, which needs its own design. [proposed]
- Making symlinks. They belong to stage 13e of the POSIX work, which has not started.
- Moving Kami or `sumi-ui` into `frameworks/`. The frameworks design does that after the Asobi pilot.
- Final icons. The present ones are placeholders. [decided]
- Network folders.
- The assistant itself, which has its own design.

**It has failed if** another app has to copy code out of Files to show a table, if a large folder makes
the window stop responding, if any other app gains access to the home folder through this work, or if a
file can be lost without the user having confirmed it.

## 2. What exists today

| Part | Today |
|---|---|
| File access | An app starts with only its own data, a scratch folder and its resources (`appd/src/files.rs`). Suzuri alone gets `/home` and more, because `appd` recognises the system's own copy (`appd/src/terminal.rs`). |
| Lists | `Kind::List` in `sumi-ui`: one text label per row, at most 256 rows, no scroll bar. Kami's `FileTree` is the same control. |
| Elements per window | At most 256, nested at most 16 deep (`sumi-ui/src/lib.rs`). |
| Menus | Drawn inside the window (`kami/src/menu.rs`). §7 lists the differences from the mockup. |
| Mouse | `windowd` sends wheel movement to the window under the pointer, and Suzuri scrolls with it. Kami ignores it, drops the modifier keys of a click, and has no double-click. |
| Windows | The whole desktop allows 5 apps and 6 main windows, with at most 3 windows per process (`windowd/src/budget.rs`). Child surfaces are limited to 6, one per window, 160 to 480 wide and 100 to 300 high. |
| Folder contents | A listing gives name and kind. Size, owner, mode and time take an open and a request per file. |
| Changes | KuraFS can report changes in a folder. `ramfsd` (`/tmp`) cannot. |
| Copying | KuraFS copies a file within one volume by sharing its blocks. The code that uses it is in `user-std/tools`. |
| Images | `sumi-gfx` draws pixel images by picking the nearest pixel, so shrinking looks rough. |
| Icons | 139 PNG files of about 300 pixels in `resources/icons`. Nothing in the system loads them. |
| Desktop surface | `windowd` has a `BACKGROUND` role that covers the screen behind all windows, with a permission for it. It cannot take the keyboard. |
| Free space | A user may ask `kurafsd` about their own home, and the answer includes the free space. Files has no route to that request yet. |

## 3. Approaches considered

**The file list**

| Approach | Trade-off |
|---|---|
| **A shared table element in Kami** (picked by the owner) | More work first. Settings, Devices and the file picker can use it, and accessibility is done once. |
| Files draws its own list | Quicker. The next app that needs a table starts again. |
| Extend `FileTree` | One label per row and copied rows are built into the control below it. |

**The 256-element limit** [proposed: the first]

| Approach | Trade-off |
|---|---|
| **No fixed count; make large windows cheap; send accessibility data in parts** | Touches layout, painting and the accessibility format. Removes the cause. |
| Raise the number | One line, but someone meets the next number, and each change still redoes the whole window. |
| Keep it and only draw visible rows | Solves lists. A long settings page or form still hits it. |

**Files' access** [proposed: the first]

| Approach | Trade-off |
|---|---|
| **A system app, recognised as Suzuri is** | Small, and no other app can get it. Files is special. |
| A "home folder" permission any app may ask for | The names `Home` and `Traditional` exist in `appd`'s policy, but nothing acts on them. It needs its own security talk, and Files should not wait for it. |
| A picker for every folder | Useless in a file manager. |

**The desktop** [proposed: the first]

| Approach | Trade-off |
|---|---|
| **Files in a desktop mode, as its own process** | Same selection, menus and dragging as a window. A crash takes only the icons. |
| Part of the Files process that serves the windows | One place fewer used, but a crash takes the icons and every window together. |
| Inside `windowd` | Puts file access and file names into the window server. |

## 4. Layers

| Layer | Holds | Where |
|---|---|---|
| Kami elements | Table, tree, icon grid, scroll bar, image and icon, toolbar, splitter, path field, status bar, menus, standard dialogs | `user-std/sumi-ui` draws and lays out; `user-std/kami` is what apps write against |
| Kami behaviour | Selection, double-click, type to jump, dragging items, undo | the same two crates |
| `sumi-files` | Listing and watching a folder, file types and their icons, copy, move, Trash | new crate, `user-std/sumi-files` |
| Files.app | Windows, layout, commands, desktop mode | new, `user-std/files` |

Rules: [proposed, from the talk]

1. **Kami knows nothing about files.** It shows items, columns and icons that an app supplies. No path,
   file kind or folder appears in its public interface.
2. **A step adds only the elements it needs.** No toolkit is built up front.
3. **Every new element also gets a page in the Kami test app**, with data that is not about files.
4. **Elements use the theme.** No colours or fonts of their own.

New Kami parts follow the rules in the [Kami elements design](2026-12-23-kami-elements-design.md), §2.

`sumi-files` is an ordinary private crate for now. Whether it becomes a framework is decided by the
checklist in the frameworks design, once the desktop or the file picker is its second user. It must not
depend on Kami, so that command-line tools can use it. The block-sharing copy moves into it from
`user-std/tools`, which then uses `sumi-files`. [proposed]

## 5. Kami without the 256 limit

Moved to the [Kami elements design](2026-12-23-kami-elements-design.md), §4. It is built before Files.

## 6. Saying what is on screen

Moved to the [Kami elements design](2026-12-23-kami-elements-design.md), §5. For Files it means: an item is a file or a
folder with its type and name, the subject is the selection, the open folder is given beside it, and the commands that change
files say so and say whether they can be undone. Jobs (step 5) report what was done, what failed and what can be
undone. Handing over access to exactly the selected files comes with step 6.

## 7. The steps

Each step is one or more milestones with a plan of its own. Steps 1 and 2 are detailed here. The later
ones say what is fixed and what their own short design must settle.

### Step 1: Browse

Files opens on the home folder and shows it as in mockup 14, without changing anything on disk.

**The window**, top to bottom:

- **Menu bar:** File (New window, Close), View (Hidden files, System folders, Sort by, Refresh), Go (Back,
  Forward, Up, Home, the Places). Menus gain entries as later steps bring them. An entry for something
  not built yet is left out, not shown disabled.
- **Toolbar:** Back, Forward, Up, Refresh.
- **Address bar:** shows the path. Enter goes to a folder that exists: absolute, `~/…`, or relative to the
  current folder. Tab completes. Anything else says that there is no such folder. Running commands from it
  comes in step 9.
- **Sidebar:** Places (Home, Desktop, Documents, Downloads, Pictures, Programs). A place whose folder does not
  exist is left out. Trash appears in step 4, the folder tree in step 6, disks in step 8.
- **Details table:** Name with icon, Size, Type, Modified. Click a heading to sort, again to reverse.
  Folders come before files. Drag a heading's edge to change its width.
- **Status bar:** number of items and the selected one. Free space arrives with step 5.

One row can be selected. Enter or a double-click enters a folder. On a file it does nothing until step 3,
and the status bar says so.

**Reading a folder**

- A worker reads names and shows them at once in name order. It then asks for size and time, visible rows
  first. Leaving the folder cancels the rest.
- Sorting by size or time waits until all values are in and shows progress. The list does not reorder
  under the pointer while they arrive.
- Changes on disk appear by themselves where the file service can report them. The selection and scroll
  position stay with the same file through a rename. When changes were missed, the folder is read again.
  In `/tmp`, Files reads again when its window becomes active and on Refresh.
- If one request per file proves slow, a listing that includes size and time is added to the file protocol.
  The builder measures first: 2,000 files in a guest, release build. Above one second for the complete
  table, the new listing is part of this step. [proposed]
- A folder that cannot be opened shows why, in the list area, with the path kept in the address bar. If
  the open folder is deleted, Files goes to the nearest folder that still exists and says so.
- File names are data. Control characters and characters that reverse text direction are shown as visible
  marks, and the real name is used for every operation.

**What is shown**

- Hidden files (starting with `.`) are off by default. View switches them on.
- View ▸ System folders shows the folders Files was given outside the home (below), dimmed. `/dev` and `/svc`
  are not among them, and `appd` itself does not have them all. Showing those as §8.13 describes needs a way
  to list names without giving access, and moves to step 9. [proposed]
- An app bundle (`.app`) is one item with the app's name. Until step 3 its icon is the placeholder for
  applications, and entering it is offered as Show contents.
- **Type** comes from the system table of the `open` work (`/sys/share/types.toml`). Until that lands, Files
  shows Folder, Application or File. No second table is made.

**Access**

- Files ships in the sealed boot image, like Suzuri, because `/applications` can be changed. `appd` recognises it
  through the table of system apps from the assistant design: place, bundle name, id, manifest and code. A copy
  elsewhere, also in `/applications`, starts as an ordinary app with no files.
- It then gets a view with `/home`, `/tmp`, `/applications`, `/usr`, `/etc` and `/sys`, under the user's own
  identity. It gets no network, no accounts or privilege service and no window or display administration.
  Later steps add what they need, each reviewed there. The file services still decide what this user
  may read.
- **One Files process serves all its windows.** [proposed] One process per window would use up the
  desktop's five app places. New window then needs nothing from `appd`. The cost is that a crash closes
  all Files windows, and that they share one memory limit. Three windows is the most today (§8).

**Icons**

- A build step scales the PNG files to 16, 32 and 48 pixels, and to twice that for scale 2, with proper
  averaging, and packs them into one file in the bundle's `resources`. Nothing decodes PNG at run time.
- Kami's `Icon` element takes pixels, a size and an optional **badge**, a second small image drawn over the
  lower left corner. Symlinks use it: the target's icon with the arrow. [decided for the look] A link whose
  target is gone shows the broken-link icon.
- Other apps bring their own icons for now. A shared system icon set needs the common resource loading
  of the frameworks design.

**New in Kami:** image and icon, toolbar, path field with completion, and double-click. The table, scroll bar,
splitter, status bar and mouse wheel exist by then, from the Kami elements design. What Files needs of them:

- **Table.** The app gives columns, a row count, a stable key per row, and a function that returns a row's
  cells. The table owns scrolling, column widths, the sort mark, hover and the focused row. The app owns the
  data and the order. Kami's `FileTree` becomes a table with one column, and the old list control goes
  once Edit uses the new one.
- **Mouse wheel.** Kami handles the scroll events `windowd` already sends, and gives them to the element
  under the pointer. The protocol does not change.

**Done when**, in a guest: walk from home into a folder, back and up, by mouse only and by keyboard only;
sort each column; see a file made in Suzuri appear without Refresh; browse a folder of 10,000 files without
the window missing its liveness check; get a clear message in a folder without permission; and a copy of
Files.app in `~/applications` cannot list the home folder.

### Step 2: Menus

Mockup 17 against Kami today, from the code:

| | Mockup | Today |
|---|---|---|
| Submenus | Open beside the menu | Replace it, with a `<` strip to go back |
| Window edge | May extend past the window | Drawn inside the window and cut to fit |
| Hover | Highlights the row | Nothing |
| Shortcuts | Dimmed, right-aligned, any key | Added after the label, only Ctrl+letter |
| Look | Raised edge, shadow, inset separators with space, arrow | Outline, one line, `>` as text |

- Menus become **popup surfaces**, which `windowd` already has. It allows one child surface per window
  today. That becomes a chain: a menu may have one submenu, and so on, at most four deep. Closing one
  closes those after it. A click outside closes all and is not passed on. [proposed]
- **Popup sizes change.** [proposed] A menu may be as small as one row and as tall as the screen, and may lie
  left of or above its window. The width limit of 480 stays. This changes the window protocol and
  `windowd`'s memory budget, which must cover the largest chain. Six child surfaces for the whole desktop
  is too few when one chain takes four, so the budget is worked out again from measurements. Menus still
  cannot take memory that is reserved for windows.
- A submenu opens on hover after a short delay, on a click, or with Right. It opens on the left when there is no
  room on the right. A menu taller than the screen scrolls.
- If a popup is refused because the pool is used up, the menu falls back to today's drawing inside the
  window. A menu must never fail to open.
- Shortcuts are shown for every key a command has, in the theme's dim colour. The menu bar uses the
  same menus.
- Behaviour that must survive: access is checked again when an entry is chosen, a menu whose window
  changed is refused, and typed letters go to the menu and not to the text below it.

**Done when** Files, Edit and the test app show menus that match the mockup at 1280×800 and 1920×1200,
in a small window near each screen edge, by mouse only and by keyboard only.

### Step 3: Select and open

- **Selection** exists by then for tables, from the Kami elements design. This step completes it for all: click, Shift+click for a range,
  **Ctrl+click** to add or remove, drag a box, Shift+arrows, select all, invert.
- It is Ctrl and not Super, because the desktop takes Super with a mouse button to move and resize
  windows, and the click never reaches the app. [proposed]
- Typing jumps to the first matching name. **Filter** (Super+F) narrows the list by text or a pattern such
  as `*.rs`. Items hidden by the filter leave the selection, so nothing unseen is ever acted on.
- Double-click, Enter and Open use the shared `open` library, with "Open with". Files gets its own
  connection to `appd` for this, as that design foresees. Bundles start their app and show their icon.
- The right-click menu has the entries of §8.13 that work by then.

**Needs:** parts 1 and 2 of the `open`/`tell` plan. Saving back needs part 3.

### Step 4: Change things

New folder, rename in place, Delete to Trash, Shift+Delete after asking, copy, cut and paste, and undo.

- Everything runs in a worker and can be cancelled. The step-5 service replaces that worker, so Files
  talks to it through one interface from the start.
- A name that exists at the destination is asked about: Replace, Keep both, Skip. Replace moves the old
  file to Trash first. [proposed] Copies are written under a temporary name and renamed when complete.
- **Trash** is one folder per user, `~/.trash`, with the files and a record of where each came from and
  when. [proposed] What is on another volume cannot be moved there in one step, so Files asks before
  deleting it for good. Emptying Trash asks first.
- Undo covers copy, move, rename and Trash. It refuses, with the reason, if the files changed since.
- Files on the clipboard work within Files. Paths mean nothing in an app with no file access, so other
  apps receive only the names as text. Giving them the files belongs to step 6.

**Its design must settle:** the record format, undo depth, name clashes in folders, and
what happens at a full disk halfway through.

### Step 5: Big jobs

A per-user file-operations service takes over from the worker, so a copy continues after Files closes.
One small window shows the jobs with progress, Pause and Cancel, as in mockup 17. Clashes are asked once
per job. Free space comes to the status bar, through the request users can already make about their own home.

**Its design must settle:** what the service may reach and who may call it, what logout and a crash do to
a running job, and how undo moves into the service.

### Step 6: Views and dragging

Icons and List views, the folder tree in the sidebar, and dragging files between folders, windows and
apps. Dragging moves within a volume and copies between volumes; Ctrl forces a copy, Shift a move.
[proposed] Another app that accepts files receives access to exactly those files, never a path or the
folder.

**Its design must settle:** how a dragged file's access is handed over and how long it lasts.

### Step 7: Properties

General and Permissions, as in mockup 16. The user's own files change directly. Other people's go through
the administrator prompt, which names the exact change. "Opens with" uses the remembered choices of the
`open` work.

**Its design must settle:** the administrator action. None exists for changing a file.

### Step 8: Desktop

- The desk shows `~/desktop` as an icon grid, plus entries for the disks and Trash. Those entries are made
  by Files. They are not files or links, so the step does not wait for symlinks. [proposed]
- Files runs in desktop mode, as its own process, started by `appd` after login and restarted if it fails.
  Only the recognised system copy may have the desk surface.
- It uses `windowd`'s existing `BACKGROUND` role: behind every window and covering the screen. New is that a click
  on it takes the keyboard, so rename and arrow keys work.
- It takes one of the desktop's app places, so the limit is raised for it (§8).
- `~/desktop` is made when it is missing, for old accounts too. Icon positions are kept per user, and a new
  file takes the first free place.
- Everything else is the grid, selection, menus and dragging of the earlier steps.

This changes the approved design, which leaves the desk bare (§8.3) and gives its surface the mouse only (§9.3).

**Its design must settle:** where the disks come from, since users cannot list them today, and where
positions are stored.

### Step 9: Power tools

Linked shell and commands in the address bar (mockup 15), two panes (mockup 17), renaming many files,
the actions folder, earlier versions and integrity (mockup 16), and letting other programs drive Files.
They are independent, so each can be its own milestone in the order the owner likes. The shell needs a
channel between Files and Fude, which Suzuri uses for its title too. Versions reuse `sumi-recovery`.

## 8. Order and other work

- Files starts after rounds 1 to 4 of the assistant design, which include steps 1 to 4 of the Kami elements
  design. [decided: the order]
- Steps 1, 2 and 3 run in that order. Step 2 depends on nothing in Files and may move up or run beside step 1,
  but both change Kami, so one session owns Kami at a time.
- Step 3 waits for `open`. Steps 5 and 6 need step 4. Step 8 needs 3, 4 and 6. Step 9's parts need step 3.
- `appd` is being changed by the `open` work, and `appd` and Fude by stage 13b. Compare branches before
  touching either.
- **Symlinks:** Files shows a link as soon as the file services report one. What Copy, Delete and Trash do
  with a link is fixed now: they act on the link, never on its target. [proposed]

**Window limits.** Five apps and six windows for the whole desktop are too few once Files, Edit and Suzuri are in
daily use, and Files can have three windows at most. Those numbers come from `windowd`'s memory budget.
Raising them is separate work for every app, best done before step 8. Until then Files says so when a new
window is refused.

**Keys that clash.** §8.13 gives Super+↑ to "up", but the window policy uses Super+Up and Super+Down for
windows. Files uses Alt+↑ and Backspace. [proposed] Undo is Super+Z as approved. Kami's own editing keys use
Ctrl for undo today, so commands must be able to have more than one key.

## 9. Constraints and checks

- **Invariants.** Step 1 adds one: which app gets the file view, how it is recognised, and what that view
  leaves out. The accessibility format has changed by then (Kami elements design). Step 2 changes
  the child-surface rules and sizes, and step 8 the background role. Each updates `docs/invariants.md` in the
  same change.
- **Review tier.** Steps 1, 2, 4, 5, 6, 7 and 8 touch permissions, a shared protocol or stored data, so they
  are Full tier. So is any change that lands on main.
- **Both architectures.** Every guest check runs on x86-64 and AArch64.
- **Memory.** An app with a window may use 22 MiB today. Files must stay within it with a 10,000-file folder
  open. The limit is not raised to make a check pass.
- **Accessibility.** Every new element can be used by keyboard alone and sends its role, name, state and
  value, as §6 describes. For a table that includes the row position and count.
- **Documentation.** The desktop has no publication yet under `docs/users` or `docs/developers`. Step 1 updates
  `docs/desktop.md` and `docs/hierarchy.md`, and reports the missing pages as a gap.
- **Host tests** cover sorting, selection, name marks, path completion, the model behind the table, and
  missed changes, without a guest.

## 10. Left to the builder

Names and signatures of the Kami types, the format of the packed icons, message encodings, how measured
text is kept, delays and pixel sizes the mockups do not give, wording of messages, and how each step is
cut into tasks.
