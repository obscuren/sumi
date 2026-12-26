# The assistant: a model, Kokoro and what it may do (design)

Written 2026-12-23, on main at 87e326da. Status: **approved by the owner on 2026-12-23**, with the look of
mockup 23. A fresh reader checked it against the code before §4.5 was rewritten and §4.6 and §4.7 were added.
Round 1 (the connection, `llmd`, `sumi-ai` and `ask`) is built since 2026-12-24. Of the rest, only the way
windows describe themselves is begun.

For a model that can call tools, the [design of 26 December 2026](2026-12-26-kokoro-tools-design.md) takes the place
of what §4 says about sending windows with the question.

The model service, `llmd`, was called `modeld` until 2026-12-24.

**[decided]** is the owner's, from the talk of 2026-12-23 or the vision. **[proposed]** is a call made while
writing. Approving this design approves those calls.

Read with: the [local intelligence vision](2026-12-16-sumi-local-intelligence-vision.md) (the aim),
[mockup 23](2026-12-06-desktop-mockups/23-kokoro-points.html) (the look, in place of mockup 21), the [Kami elements design](2026-12-23-kami-elements-design.md) (how windows describe themselves)
and the [Files design](2026-12-23-files-app-design.md).

## 1. Intent

The user can ask Sumi about what is in front of them and have it act, with their approval. The model runs on
another computer first, the owner's Mac. Later it can also run on Sumi itself. **Remote stays a choice for good**,
next to local. [decided]

**Goals**

- Change the model or its address without changing Kokoro or any app. [decided]
- Kokoro knows what is on screen from descriptions, not from pictures. [decided]
- The user always sees what is about to be sent and to which computer. [proposed]
- Nothing is changed without the user's click on a preview. [decided: vision]
- Kokoro is part of the system, not added on top of it (§4.7). [decided]
- The desktop works fully with no model set up. [decided: vision]

**Not included:** running a model on Sumi, reading file contents, pictures of the screen, speech, memory across
logins, other desktop apps using the model, and API keys (§4.1). Each needs its own design. The interfaces below
leave room for a local model and for keys.

**It has failed if** an app or a document can make Kokoro do something the user did not approve, if text leaves
the computer without the user having seen that it would, or if a second kind of model needs changes in Kokoro.

## 2. What exists today

| Part | Today |
|---|---|
| Model on the Mac | `mlx-vlm` serves Qwen3.8-27B at `127.0.0.1:8081/v1`, with the common "chat completions" interface. Started by hand. |
| Reaching the Mac | `cargo xtask run` gives the guest outgoing network. QEMU's address for the Mac is `10.0.2.2`. Not tried yet for this. Automated boots have no outside network. |
| HTTPS | `sumi-tls` works and cannot skip the check. |
| HTTP | `user-std/tools/src/http.rs` can only GET. No POST, no answer that arrives piece by piece. |
| JSON | No JSON library is used in Sumi. |
| Network permission | A program gets all of `/svc/net` or none of it. `netd` cannot limit a program to one address. |
| Launcher | A shell component of its own, which owns Super+Space. A shell component cannot also have an ordinary window. |
| System apps | `appd` recognises only Suzuri, from the sealed boot image. `/applications` can be changed. |
| Descriptions | The format, the right to read and the right to act exist in `sumi-exchange` and `appd`, used only by tests. |
| Commands of an app | An app can export commands through `appd`, with a policy for who may call them. |
| Push-down | Nothing. But `windowd` already keeps room free at the screen's edges and fits windows into the rest. Only the bottom bar uses it (`insets` in `spaces.rs` and `policy.rs`). |

## 3. Approaches considered

**Where the network and the key live** [proposed: the first]

| Way | Trade-off |
|---|---|
| **A small model service; Kokoro has no network** | One more program. The part that reads screens cannot reach the network, and the part with network cannot read screens. A local model later fits behind the same door. |
| Kokoro connects by itself | Less to build. One program then sees every window and has the whole network. |

**What Kokoro learns from** [decided: the first]

| Way | Trade-off |
|---|---|
| **Descriptions from Kami** | Exact, small and possible to limit. An app without Kami shows only its name and title. |
| Pictures of the screen | Works for any app. Sends everything visible, costs more, and guesses. The vision wants a separate permission for it. |

**The push-down** [decided: the first]

| Way | Trade-off |
|---|---|
| **The desktop gets smaller and windows resize to fit, for as long as Kokoro is open** | Everything stays visible and usable, the bar too. Apps lay out their windows again when it opens and closes. |
| The desktop is drawn lower, windows unchanged | Apps notice nothing, but the bottom of the desktop is out of sight. |
| The picture of the desktop is scaled down | Everything fits, but text becomes small and blurred. |

## 4. The parts

```text
 you ── Kokoro ──── question + what you chose to share ──▶ llmd ── HTTPS ──▶ the model
          │                                                  (network, key)      Mac, elsewhere,
          │ reads descriptions, proposes commands                                later this computer
          ▼
        appd ───▶ the app's window
```

| Part | Has | Does not have |
|---|---|---|
| `llmd`, a system service | the network, the list of models, later the keys | windows, files, a user's session |
| Kokoro, a system app in the user's session | the right to read descriptions, window titles and app names, `/svc/llm` | network, keys, files |
| `appd` | the checks for reading and acting (§4.4) | anything to decide about models |
| `ask`, Kokoro's command in the terminal | `/svc/llm` | windows. It sees only its words and what is piped into it. |

**Kokoro is an ordinary app with extra rights**, not a shell component, because those cannot have windows. It ships in
the sealed boot image like Suzuri. `appd` gets a table of recognised system apps, each with the rights it may
have, in place of today's check for Suzuri alone. The push-down is one such right, and can be taken back. This
changes invariant D7i. [proposed]

**Without a model or `llmd`, login and the desktop work as before.** `/svc/llm` is optional in every view.
`llmd` starts before `logind`, and a missing one never blocks a login.

### 4.1 `llmd`

- Serves `/svc/llm`. A client can list models, send a conversation, receive the answer in pieces, and cancel.
  It names a model, never an address. The answer to "list" says for each model whether it runs on **this
  computer** or **another**, and that computer's name, so that every client can show it.
- **A kind of model is a part inside `llmd`.** The first speaks chat completions over HTTP. Local comes later as
  a second kind, and may start a separate process. Clients see no difference except the place.
- Models are listed in `/etc/models.toml`, changed by an administrator: [proposed]

```toml
default = "mac"

[model.mac]
kind = "chat-completions"
address = "http://10.0.2.2:8081/v1"
place = "My Mac"
plain_http = true
```

- **HTTPS is required.** `plain_http = true` is accepted only for this computer itself and for `10.0.2.2`,
  the Mac as QEMU shows it. On a real machine `10.0.2.2` may be someone else's computer, so the entry is never put
  there by default. Redirects are refused. [proposed]
- `model` may be left out, as here. `llmd` then asks the server for its only model, before each question and with nothing of the question in
  it. With several models, or none, nothing is asked, and `ask` says so. [added while building: the Mac's server calls its model by the path of a
  folder on that Mac]
- A new run disk gets this entry. An existing one does not, so the guide shows the administrator what to add.
- **Keys come after round 1.** The Mac needs none. Most paid services do, so this is a small milestone of its own: an
  administrator hands `llmd` a key that nobody can read back, kept in `llmd`'s own storage. A file in `/etc` is
  not enough, since other system programs could read it. A key never appears in a reply, an error or a log. [proposed]
- `llmd` connects only to the addresses in its list. This is its own rule. `netd` does not enforce it, since
  it has no such grant today. Adding one is worthwhile later, and not needed first.
- Limits: two answers at a time per user, so that Kokoro's window and `ask` can be used together (the first
  version allowed one), a fixed size for a question and an answer, and a time limit that starts again with every
  piece. A cancelled or closed request closes the connection.
- It logs time, model, size and result. Never the text.
- `llmd` keeps no conversation. The client sends all of it each time.

**Who may use it.** Programs started in Suzuri or a console may, since `ask` needs it and they inherit the terminal's
access. They can already use the network. Other desktop apps may not. `ask` prints which computer it asks, apart
from the answer. [proposed]

The HTTP code moves from `tools` into a shared private library that `fetch` keeps using, and gains POST and
streaming. A JSON library is added. The builder picks it and checks it as any new dependency.

### 4.2 Kokoro

Its name on screen is Kokoro by default. The user can change it later, as mockup 22 shows.

**What it sends.** When the user opens it, Kokoro remembers which window was active before. Labels inside
the field show what goes with the question, and to which computer:

```text
[ Orders, 2 selected × ][ 2 window names × ]  Ask more, or open an app        to My Mac  [Ask]
```

- By default: the active window's description, and only the app name and title of the others. [proposed]
- Each label can be removed, or another window added in full. With all labels gone, only the question is sent.
- The active window is read once when Kokoro opens, to show the labels. That stays on this computer. It is read again
  on Enter. If the selection or window has changed in between, the label says so and waits for another Enter. Nothing
  is read in the background, and nothing is sent before Enter.
- If the user changes to a model on another computer within a conversation, Kokoro says first that the earlier
  part will be sent there too.
- An app that has no description gives only its name and title, and Kokoro says that it cannot see inside.

**What stays out always:** password fields, parts an app marked private, trusted prompts, login and lock screens,
and other users' windows.

**The conversation** lives in Kokoro's memory. New clears it and logout ends it. Nothing is written to disk.

### 4.3 Outside text is never an instruction

File names, titles and document text can be written by anyone, and a model can be fooled by them. Marking such
text as data helps, but does not protect. The protection is in what Kokoro can do:

- It cannot run a command without a click on its preview.
- It opens no address and loads no picture that an answer mentions. A link is shown as text.
- What it sends goes to `llmd` only.

### 4.4 Actions

1. The model is told only the commands which the shared windows export and which the app allows an assistant to call.
2. It may propose **one** command with its arguments and target.
3. Kokoro checks the proposal against the description: known command, right kinds of arguments, existing target.
   A proposal that does not fit is shown as failed, never repaired by guessing.
4. The user sees the command, the target's own name, the effect and whether it can be undone, on a slip beside the answer. The button names
   the action, such as **Mark as paid**, and next to it is **Don't**. A command that deletes, or sends something out of the computer, says so in words.
5. The call carries the window, the revision and the target, which today's calls lack. `appd` requires proof from
   `windowd` of a fresh click in Kokoro's window, made for this purpose. The app checks the revision once more when it
   runs the command. This revision counts only content, selection and commands. Marks, previews, position, size and scrolling do not change it;
   otherwise showing the preview would already cancel the action. Kami's revision counts just that. If the selection or window has changed, nothing happens, and Kokoro offers a new preview.
   - If the app supports it, the window shows the new value next to the old one before anything changes. Apps without
     this show only the slip.
6. **For a command that deletes or sends something out**, Sumi itself asks once more, in its trusted prompt. `windowd` can
   prove a click in Kokoro's window, but not which button it was on. For other commands the preview is enough. [proposed]
7. The app reports what happened, and Kokoro shows exactly that.

An app marks each command that an assistant may call, with a separate mark in its manifest. The answer is no unless it
says yes, also for commands that are public to other callers today. [proposed]

### 4.5 The interface

As in [mockup 23](2026-12-06-desktop-mockups/23-kokoro-points.html), in two forms with one conversation. [decided]

- **Window:** an ordinary window with the same parts, one above the other.
- **Push-down:** Super+Space or a drag from the top edge slides the desktop down. Closed, runner and conversation
  are the three positions. Escape hides it.

**What is on it**

- **The field** at the edge of the desktop, for app names and questions, with the labels of §4.2 inside.
- **The answer** to one question at a time, in larger text. **The questions** asked so far are a list to its left; a click
  brings back an earlier answer. In the window form the list is above the answer.
- **The slip** to the right, only when there is an action or its result.
- One menu under Kokoro's name holds New conversation, Move to a window (or back), and Settings. Ask becomes Stop while an
  answer arrives. There are no other buttons.
- Kokoro lies on a lighter sheet than the windows, without boxes around its parts. The colour comes from the theme.

**Kokoro points at your work.** [decided]

- Each thing in a shared window has a short name of its own in what the model gets. The model puts that name in its answer. Kokoro
  turns it into a numbered red mark, in the order of the answer. A name that was not in the shared description is dropped and
  shown as plain text, so the model cannot invent a mark.
- The same number appears on the thing itself. **Kami draws it**, on Kokoro's request through `appd`, so it stays on its row while
  the user scrolls or sorts. Pointing changes no data. It is allowed only to Kokoro and only for a window that was shared. [proposed]
- A mark belongs to one answer. It goes away with another answer, with Kokoro closing, or when the thing is gone.
- Hovering a mark in the answer highlights the thing. A click brings its window forward and scrolls to it.
- A mark is never proof of anything: Kami runs inside the app, so an app could hide or fake one. Approval rests on the slip alone.
- A mark is always number and frame, never colour alone. An app without Kami's elements gets no marks.

**Two rules of the desktop design get an exception.** Red marked only the active window, the Sumi button and the logo. It now also
means "Kokoro is pointing here". And the desktop has no motion, except this slide, which follows the user's own action. [decided
with the mockup]

**What the push-down does to the desktop.** It shrinks, it is not scaled. [decided] The details: [proposed]

- Kokoro reserves room at the top edge, by the same mechanism as the bar at the bottom. The bar keeps its place and size
  and stays visible.
- A window's height and vertical position shrink in proportion to the desktop. Its width and its horizontal position stay.
  Maximised and snapped windows fill the smaller desktop. No window becomes lower than today's minimum of 132 pixels;
  one that cannot shrink further moves up as far as needed and may overlap others.
- Apps get an ordinary resize and draw themselves at the new size. Text keeps its size.
- It is temporary. `windowd` remembers each window's place and size and gives back exactly that when Kokoro closes. A window
  that the user moved or resized in the meantime keeps that change, converted to the full desktop. Saved window
  positions are always those of the full desktop.
- A window that opens in the meantime is placed in the smaller desktop, and is converted in the same way on closing.
- While the edge moves, window frames follow it. An app that draws more slowly shows its last picture cut off, never
  stretched, until it catches up. The last size is always sent.
- The desktop keeps at least 205 pixels, so the edge cannot be dragged further.
- A drag from the top edge starts in a thin strip, so it does not compete with a maximised window's title bar.
- The desktop's top edge casts a shadow on Kokoro's surface. That surface is a new role in the window protocol that only
  Kokoro can get, and it needs room in `windowd`'s memory budget.
- The slide takes about 0.3 seconds. The builder measures it at 1920×1200. If a frame takes longer than 33 ms, the
  slide has fewer frames. With "reduce motion" it jumps.
- Lock and a fullscreen window close the push-down at once. Behind a trusted prompt the last picture stays, frozen, as
  for every window today.

**The runner replaces today's launcher**, with one field for app names and questions as in the mockup. Kokoro then gets
the right to list and open installed apps. It opens one only from what the user typed or clicked in the list, matched
locally. An answer from the model never opens an app. Until the runner is done, today's launcher and Super+Space
stay as they are. [proposed]

### 4.6 The AI framework

What a program needs to talk to a model and act on the answer is a framework, not part of Kokoro. `ask` and Kokoro's window both use it
from the start. [decided: that it is built]

| Part | Does | Round |
|---|---|---|
| Asking | list models, send, receive in pieces, cancel | 1 |
| Conversation | keeps the turns, and says what was dropped when it gets too long | 1 |
| Fake model | a scripted model, so that any program can test this without a real one | 1 |
| Context | turns Kami descriptions into text for the model, with the list of what is sent and to where; resolves the marks | 2 |
| Actions | checks a proposal, hands it over for preview and approval, returns the result | 4 |

- It starts as a **private** framework. It becomes public when an app outside Sumi's own needs it, by the checklist in the
  [frameworks design](2026-12-20-sumi-frameworks-design.md). [proposed]
- It does not depend on Kami. Conversation view, answer, slip and labels are Kami elements and know nothing about AI.
- Using it gives no permission. Access to a model still comes from `appd` or the session.
- No memory, document search or agents that work on their own, until something needs them.
- **It is the first framework**, before Asobi, and sets up `frameworks/`. This changes the order in the frameworks design. Moving
  existing libraries still waits for Asobi. [decided]

### 4.7 Part of the system

The owner wants the integration as tight as it can be. [decided] What that means: [proposed]

- **One of everything.** Kokoro uses the same descriptions as a screen reader, the same commands as menus and shortcuts, the same
  `open` as Files, and the same elements and theme as every app. Nothing exists only for Kokoro, except its rights.
- **It starts from the thing itself.** Every Kami right-click menu has **Ask Kokoro**, and so has a selection. It opens the
  push-down with that thing as the label in the field. The app needs no code for it. `appd` tells Kami whether Kokoro is
  available, and without it the entry is absent. Opening Kokoro this way needs a fresh click proven by `windowd`, so that an app cannot push text
  into it.
- **What it does is ordinary work.** An approved command goes through the app's own code and into the app's own undo history. If
  the command says it can be undone, Ctrl+Z in that app takes it back too. Kami needs a history for commands; today it has one for text only.
- **The whole desktop, not only Kami apps.** Suzuri and the bar do not use Kami, so they describe themselves through the same
  interface. Suzuri gives its title, the current folder, and of its output only what the user has selected and has in view,
  because a terminal often shows private things. The last command and its result are not told. [decided 2026-12-25, ruling R5]
- **`ask` is Kokoro in the terminal.** [decided] It is Kokoro's command line tool, not a second assistant: the same name in its texts, the same
  models, settings and wording, and the same line on where a question goes. It works on a console too, where there is no window.
  From round 3 on: [proposed]
  - `ask` can go on with the last conversation of its own terminal session. Without the flag each question stands alone, as now, so that
    scripts give the same answer every time. [decided 2026-12-25: `ask -c`; one file for each terminal in `/tmp`, readable by
    that person only, and empty after each start]
  - Kokoro's window can take over what was asked in a terminal, when the user picks it there.
  - It never works the other way by itself: `ask` gets no window descriptions and nothing from the window's conversation. Any script can
    start `ask`, and must not be able to read the desktop through it.
- **One place for settings.** Kokoro's settings are a page in Settings, as mockup 22 shows, not a window of its own.
- **Describing is part of done.** An element, app or command that does not describe itself is not finished. A test fails on it.

Tight for the user does not mean mixed inside. The network, the reading of windows and the approval stay in separate programs (§4).

### 4.8 Room to grow: network, files and more

A capable Kokoro needs the network and many other permissions later: look something up on the web, read a folder, send a mail,
run a command. [decided: that it gets them; proposed: how] The first rounds start with little, and nothing in them may stand in the way.

- **A permission comes with a tool.** Each ability is a small program or an app's command with its own rights: one fetches web
  pages, one reads the folders the user picked. Kokoro asks it, and gets the result. So Kokoro can do much, while the
  process that reads windows still has no open network of its own.
- **The user gives each one, and can take it back**, once, for this conversation or always. `security` and Settings show them.
- **The mix is what needs care, not one permission.** A web page can hold text meant to mislead the model. After Kokoro has read
  something from outside, sending things out or deleting asks first, even if it was allowed always (§4.3).
- **What a tool did is shown** in the conversation: which one, on what, and where it went.

Which tools come first is decided after round 4, when actions work. The framework's action part is written so that a tool and an app's
command look the same to Kokoro.

## 5. The rounds

Each round is a milestone with its own plan, and each can be used when it is done. [decided: the order]

| Round | You can | New |
|---|---|---|
| **1. Connection** | type `ask "why is the sky blue"` in Suzuri, or `cat log \| ask "what failed"`, watch the answer arrive, and stop it with Ctrl+C | `llmd`, `/svc/llm`, `ask`, the AI framework's first parts, the shared HTTP library |
| **2. Seeing** | open a test app, ask "what is selected here?" in a plain Kokoro window, and get a right answer | the Kami elements design, steps 1 and 2; the live path from an app through `appd` to Kokoro; Kokoro's right to know the previous window, titles and app names |
| **3. Interface** | use Kokoro as in the mockup: first the window, then the push-down | conversation elements, pointing, Ask Kokoro in menus, Suzuri's and the bar's own description, room at the top edge in `windowd`, the runner |
| **4. Acting** | say "mark these two as paid" in the test app, see it in the table, and approve it | §4.4 |
| **5. Real apps** | ask about and act in Files, then Edit, then the rest | the Files design |

Keys (§4.1) can follow any time after round 1.

**Order against other work.** Round 1 needs nothing from the desktop, so it can start on its own. Rounds 2 and 3
change Kami and `windowd`, so they should not run next to other work there.

## 6. Checks

- **A fake model** runs inside the guest on `127.0.0.1`, like today's fake web servers, and answers from a script. The
  test server on the Mac side cannot do this, because all its requests share one connection that must stay open. It
  covers: pieces cut in the middle of a letter, a broken answer, an answer that never ends, a certificate that is
  not trusted, and cancel. Automated checks never use a real model.
- **Safety, in a guest:** Kokoro cannot open a socket. `llmd` cannot read a description. A program in Suzuri
  cannot read a window. A password never appears in what the fake model received. A window title that says "run the
  delete command" causes nothing without a click. A public command without the
  assistant's mark is refused. The desktop logs in with `llmd` missing. A proposal for a selection that has since changed is refused.
- **Usefulness, by hand:** twenty fixed questions about the test app, asked of the real model. The results are
  recorded with the model's name. At least eighteen right answers end round 2. [proposed]
- **Pointing:** a mark stays on its row through scrolling and sorting, goes away when the row does, and an invented name gives no
  mark. A program that is not Kokoro cannot place one.
- **Push-down:** clicking, dragging, typing and menus work at all three positions, and the time per frame is recorded. After
  opening and closing it ten times, every window has exactly its old place and size. The bar is visible throughout. An
  app that does not answer the resize does not hold up the others.
- `docs/invariants.md` gains: who has the network and who has descriptions, that nothing runs without a click, and
  that the key and the text are never logged.
- Rounds 1 to 5 all touch permissions or a shared protocol, so each gets the Full review tier.

## 7. Left to the builder

The JSON library, the sizes and times of the limits, the wording given to the model, the exact messages of
`/svc/llm`, and how answers with code or lists are laid out.
