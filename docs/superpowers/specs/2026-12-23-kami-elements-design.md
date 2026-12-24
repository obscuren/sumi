# Kami elements that describe themselves (design)

Written 2026-12-23, on main at 87e326da. Status: **approved by the owner on 2026-12-23.** A fresh reader
checked it against the code before pointing was added. Nothing here is built. **[decided]** is the owner's. **[proposed]** is a call made while writing; approving this design approves it.

Read with: the [assistant design](2026-12-23-assistant-design.md), the [Files design](2026-12-23-files-app-design.md),
the [frameworks design](2026-12-20-sumi-frameworks-design.md) and the [desktop design](2026-12-06-desktop-design.md) §9.11.

## 1. Intent

Kami gets the elements that apps need, and every element can say what it is, what is selected and what can be done
with it. That serves the assistant, a screen reader and our own tests with one description. A small test app
proves it before any real app depends on it. [decided]

**Not included:** a screen reader, moving existing code into `frameworks/`, and elements that no planned app needs.

**It has failed if** an app has to write its own description for an ordinary element, if the description says
something else than the screen shows, or if the elements turn out to fit only the test app.

## 2. Rules for new parts

- **Built to the framework rules, in Kami where it is.** [proposed] The frameworks design wants the Asobi pilot done
  before existing libraries move. New parts follow the rest of it from the start: typed errors, public
  documentation with an example that uses only the public interface, host tests, one definition of each shared
  type, and no authority gained by linking. They count as Experimental. Moving them later is then simple.
- **Kami knows nothing about files or AI.** Apps supply items, columns, icons, kinds and names.
- **A step adds only the elements it needs.**
- **Elements use the theme**, with no colours or fonts of their own.
- **An element is done** when it works by mouse and by keyboard alone, describes itself (a test fails if not), has a page in the test app and
  has an example in its documentation.

## 3. The test app

A small Kami app, put only in test images. It replaces the separate gallery which the Files design planned. Its
pages are about a made-up print shop, not about files:

| Page | Shows | A question to ask Kokoro |
|---|---|---|
| Orders | table with 5,000 rows, sorting, several rows selected, a splitter with details | "What is selected, and what does it cost together?" |
| Customer | text fields, checkbox, choice, a password, a part marked private | "Which required fields are empty?" |
| Commands | rename, mark as paid, delete an order, undo | "Mark these two as paid" (assistant round 4) |
| Drawing | a control the app draws itself, with its own description | "What does the chart show?" |
| Description | the description of another page of the same window, as text | |

## 4. Kami without the 256 limit

**Why it is there.** Two separate limits have the same number. `sumi-ui` refuses the 257th element, and
the accessibility snapshot of a window may hold 256 nodes and 48 KiB. The second is a real boundary: the
data goes to another process. The first protects nobody, because the elements are in the app's own memory,
which its job already limits. But today every change rebuilds and measures the whole window, so simply
removing the number would let apps become slow.

**The change** [proposed]

- **No count in `sumi-ui`.** `MAX_NODES` and the 256-row checks go. An app that builds too much runs into
  its own memory limit, as with any other data.
- **Nesting stays limited**, because the code calls itself for each level. The limit rises from 16 to 64.
- **Work follows what changed.** Measured text is kept between rebuilds, and an unchanged part of a window is
  neither measured nor laid out again. Finding what is under the pointer no longer lists every element.
- **Long lists never become elements.** Table, tree and grid ask the app only for the rows on screen. A
  folder of 50,000 files costs the same per frame as one of 50.
- **Accessibility data travels in parts.** A snapshot is sent as numbered parts of at most 48 KiB with one
  revision. The receiver accepts at most 4,096 nodes and 1 MiB for a window, checks each part as strictly
  as today, and drops a set that is incomplete or mixes revisions. If a window has more, the elements on
  screen are sent first and the snapshot says it is cut short. Tables send the visible rows, the total
  number of rows and the position of the first.
- **The live path comes in step 2 below.** No shipped app publishes this data yet.

**Shown to work by:** a window of 5,000 labels and buttons that opens, scrolls and takes typing; and a
key press in that window that measures only the text that changed, counted in a host test. The time per
key press is measured in a release build before and after, and recorded.

## 5. Saying what is on screen

The [local intelligence vision](2026-12-16-sumi-local-intelligence-vision.md) wants the user to select two
invoices, say "put the totals from these into a spreadsheet", and be understood. It prefers that apps describe
themselves over screenshots, and asks each earlier design to check that they can. This section is that check. Files is the example here;
the test app shows the same with orders.

**One description, three readers.** A screen reader, a guest test and an assistant ask the same questions: what
is this, what is selected, what can I do. Kami answers them once. Nothing in the interface mentions AI, and an
app that uses Kami's elements gets most of it without extra work. [proposed]

**What was missing before step 1** (on 23 December 2026)

| Question | Then |
|---|---|
| What is it? | Ten roles, such as button, list and canvas. No table, row, tree or image. A drawing of the app's own is a canvas with at most a label. |
| What state is it in? | Enabled and focused. Not selected, checked, expanded, busy or sorted, and not "row 40 of 900". |
| What does it stand for? | A text label. Nothing says that `North Paper.pdf` is a file, or of which type. |
| What does "this" mean? | Nothing. A reader must guess from the focus. |
| What can be done? | Press, focus and select. The window's commands are not described. Exported actions have a description, but no argument names and nothing about what they change. |

**What Kami adds** [proposed]

1. **Fuller elements.** Roles for the new elements, the states above, and an optional short description. The
   elements fill these in themselves. An app that draws its own control describes it through the same interface.
2. **Things, not only labels.** An app can say what an item stands for: a kind ("file"), a type
   (`application/pdf`), a name, and a key that means something only to that app. Kami passes them on and does
   not know what a file is. A key is not a path and gives no access.
3. **A subject for each window.** The answer to "this": the selected items or the selected text. The open
   document or folder is given beside it, also when something is selected. Selected table rows come with their cells, also when they are scrolled out of sight, up to a
   limit. Beyond that it gives the total and says it is cut short. Kami's selection behaviour keeps it up to date. It carries the window's identity
   and a revision that counts content, selection and commands, but not positions, scrolling or marks, so a later request about a selection that has changed is refused, not applied to
   something else.
4. **Commands that explain themselves.** A command gets, besides its label, one sentence on what it does, names for
   its arguments, and its effect: only shows, changes, deletes, or sends out of the computer. It also says whether it can be
   undone. Menus, shortcuts and later `tell` and an assistant all read this one table. A command stays
   private unless the app exports it, as today.

For the example above, Files would say:

```text
Window    Files, folder "December", 5 items sorted by name
Subject   2 selected: file "North Paper.pdf" (application/pdf)
                      file "Studio Ink.pdf"  (application/pdf)
Commands  open      shows     Open with the app for its type
          rename    changes   Give it another name          undo: yes
          trash     deletes   Move to Trash                 undo: yes
```

**Rules**

- **Nothing is sent unasked.** An app hands out its description when a permitted reader requests it. The
  only one is Kokoro, under the rules of the assistant design. A screen reader gets its own permission later.
- **Seeing is not opening.** The description holds names, types, selected items and the text that is on screen or selected. It never
  opens a file, and a text area says how much more there is without giving it. Reading one
  needs access that the user hands over, by the same means as dragging a file to another app (Files, step 6).
- **Seeing is not doing.** Reading a description and running a command stay two separate rights.
- **Secrets stay out**, as today: a password field gives no value, no length and no sign of change. An app can mark any
  part of a window private, and then only its role is given. (As built, a reader can tell a little more: that the
  part is there, between which elements, and by the scrolling around it where the focus is. See D7h in
  [the invariants](../../invariants.md).)
- **Text from outside is marked as data.** File names, document text and app-supplied names are marked as content,
  apart from Kami's own fields. A file called "delete everything" must not read like a command.
- **The declared effect is a claim by the app.** It is there to inform a preview. Whoever runs a command for someone
  else still decides from permissions, not from this field.

**Shown to work by:** the test app has a page that prints a window's description as text, and host tests compare
it. For the invoice example, that text alone must answer: which app and folder, which items are selected and of
what type, what can be done with them, and which of those cannot be undone. A test with a hostile file name and
one with a password field show that the rules hold.

**Pointing.** Any element, table row or item can carry a numbered mark, placed on request by a reader with the right to point
(assistant design, §4.5). Kami draws the number and a frame in the theme's red, keeps it with the item while the view scrolls or
sorts, and can scroll to it. The app needs no code for it. A mark names its item by the item's lasting key, not by
the revision, and does not change the revision that commands are checked against. A screen reader can ask for the marks. [decided: the look; proposed: the mechanism]

**The live path.** An app sends nothing until asked. When Kokoro asks, `appd` checks the right to read, asks the
app's window for its description, checks what comes back as untrusted data, and passes it on. The app has one
second. After that Kokoro is told that the app did not answer. A description belongs to one window and
one revision, and `appd` keeps it only for the request and a following action. [proposed]

## 6. The steps

| Step | Elements and behaviour | For |
|---|---|---|
| **1. Core** | §4; table with sorting and selection; scroll bar and scroll area; mouse wheel; the existing checkbox, choice, scroll area and split layout brought up to §2; status bar; the new description format with states, things, subject and commands | the test app, pages Orders, Customer, Drawing and Description |
| **2. Live path** | text that wraps; `appd` route and the right to read; a plain Kokoro window with a field and an answer | assistant round 2 |
| **3. Conversation** | code blocks and lists in text; marks in text and on items; a field with removable labels inside; a list of questions; the action slip | assistant round 3 |
| **4. Commands** | explained commands, effect and undo, showing a new value next to the old one before the change, the mark for an assistant in the app's manifest, page Commands | assistant round 4 |
| **5. For Files** | icons, toolbar, path field, menus as in mockup 17, then what each Files step needs | the Files design |

Step 1 is the largest, and gets a plan with several milestones. The description format changes once, in step 1, with
room for everything later steps use. Existing apps keep working through every step. Edit moves to the new elements
when Files has used them, not before.

## 7. Checks

- Host tests for layout, selection, sorting and descriptions, with golden text for each test app page.
- In a guest: every page that exists by then, by mouse only and by keyboard only, at 1280×800 and 1920×1200.
- One test compares each visible row and button with the description, so that the two cannot drift apart.
- The time and memory for a key press, a scroll and a 5,000-row table are recorded before and after.
- Steps 1, 2 and 4 change a shared format or permissions and get the Full review tier. Step 3 gets the Standard tier
  if it touches neither. The rules of §5 go into `docs/invariants.md` next to D7h.

## 8. Left to the builder

Names of the public types, the exact format, the look of elements without a mockup (following the theme), and
the made-up data of the test app.
