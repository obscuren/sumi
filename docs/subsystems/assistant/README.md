# Kokoro, the assistant

Kokoro is Sumi's assistant. `ask` is its command for the terminal. On the desktop,
`user-std/kokoro` starts unseen and comes down as a panel from the top of the screen, with Super+Space or by the
upper edge. The panel is new. In a guest it came down as one line, looked into a terminal window, was moved to a window and was
closed. It was asked a question, closed by its edge, and showed the answer at the next opening (`kokoro-check` on x86 and
aarch64, 25 December 2026). Not run in a guest yet: a lock while an answer runs.

This subsystem holds `ask` and what it needs to put a question to a language model.
Other programs of this repository can use the same parts. Sumi runs no model of its own. A
model runs on a server, and an administrator says which servers may be asked.

- **`llmd`** is the model service at `/svc/llm`. It reads the list of models in
  `/etc/models.toml`, connects to a model's server and passes the answer on in pieces. A
  client names a model, and never an address.
- **`sumi-ai`** is the framework that Kokoro and `ask` share. It has the client
  of `/svc/llm`, and a stand-in for tests. It is private to this repository.
- **`ask`** is Kokoro's command line tool. It asks one question and prints the answer. It
  sees only the words and what is piped in, and does nothing on the computer. No model gets tools from it. It tells
  the model so. For `ask -c` it keeps
  [the last conversation of each terminal](../../reference/assistant/ask-command.md#the-last-conversation)
  in a private file in `/tmp`, and sends it along only with `-c`. So a piped text that steers the model
  can change the answer, and with `-c` the later answers of that conversation, and nothing else.
- **`llmfake`** is a server with set answers, for checks. **`asktest`** asks it what `ask`
  cannot: it stops an answer from another thread, and asks at a place that has changed. Both are
  only in test images and on test disks.
- **Kokoro's window** (`user-std/kokoro`) sends a question with what the person sees in the
  window, and only when they press Enter or **Ask**. A model with `tools = true` gets no window with the
  question. It can list the windows the person left in the label, look inside one and search its tables,
  including rows outside the view. It can also offer a new CSV file from the results. The person checks
  the preview, presses **Save…** and confirms in Sumi's own box to write the file.
  Kokoro shows each step. The three reading tools have run in a guest with `llmfake`
  only (`kokoro-check` on x86 and aarch64, 26 December 2026). The list of models on a new disk has
  such a line, and an older disk needs it added. The page for
  users says [how it works](../../users/assistant/asking-a-model.md#the-window-of-kokoro).

`llmd`, `sumi-ai` and `ask` are round 1 of the [assistant
design](../../superpowers/specs/2026-12-23-assistant-design.md). Kokoro's window is from round 2, which
is not finished. The [design of the tools](../../superpowers/specs/2026-12-26-kokoro-tools-design.md) says what a
model can ask for, now and later. These are planned and
not built: keys for paid services, a model on this computer that
Sumi brings itself, and actions in Files. Of the other apps
opened from the desktop only the terminal has access to `/svc/llm`. Kokoro's window has it too, and can
also ask which windows are open and [read one](../../internals/desktop/reading-a-window.md) while it is in
front. A copy of Kokoro that somebody installs can do
neither.

## Reading paths

Start with the page for your role.

<!-- sumi:topics:start -->

- users · [Ask a language model](../../users/assistant/asking-a-model.md) (current)
- developers · [Ask a model from a program with sumi-ai](../../developers/assistant/using-sumi-ai.md) (current)
- administration · [Set up the models that people can ask](../../administration/assistant/setting-up-models.md) (current)
- internals · [llmd: one loop and a thread for each answer](../../internals/assistant/llmd.md) (current)
- contributing · [Change the protocol of /svc/llm](../../contributing/assistant/changing-the-protocol.md) (current)
- engineering · [Check asking with the fake model and a real one](../../engineering/assistant/model-checks.md) (current)
- reference · [ask](../../reference/assistant/ask-command.md) (current)
- reference · [/etc/models.toml](../../reference/assistant/models-file.md) (current)
- reference · [The /svc/llm protocol](../../reference/assistant/model-service-protocol.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

AI1 to AI5 in [the invariants, section
19](../../invariants.md#19-models-assistant-round-1) say where `llmd` may connect,
what may leave the computer, who can ask, what is logged, and that login does not wait
for it. AI6 there says when Kokoro's window may send a question, and with what. D7j in section 11
says how the desktop tells the real Kokoro from a copy, and D7u when it may read a window. NET12 to
NET14 cover the certificates of `https`.

The paths are in the [file hierarchy](../../hierarchy.md). The wire format is
`crates/sumi-proto/src/llm.rs`.

Decisions are in the [assistant
design](../../superpowers/specs/2026-12-23-assistant-design.md) and the [plan of round
1](../../superpowers/plans/2026-12-23-assistant-round1-connection.md). The framework
follows the [frameworks
design](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md).
