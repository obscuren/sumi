# Kokoro, the assistant

Kokoro is Sumi's assistant. `ask` is its command for the terminal. Today `ask` is all
that you can use of Kokoro. The library behind its window, `user-std/kokoro`, decides what
goes to a model and is there already, but no program uses it yet.

This subsystem holds `ask` and what it needs to put a question to a language model.
Other programs of this repository can use the same parts. Sumi runs no model of its own. A
model runs on a server, and an administrator says which servers may be asked.

- **`llmd`** is the model service at `/svc/llm`. It reads the list of models in
  `/etc/models.toml`, connects to a model's server and passes the answer on in pieces. A
  client names a model, and never an address.
- **`sumi-ai`** is the framework that Kokoro and `ask` share. It has the client
  of `/svc/llm`, and a stand-in for tests. It is private to this repository.
- **`ask`** is Kokoro's command line tool. It asks one question and prints the answer. It
  sees only the words and what is piped in, does nothing on the computer, and remembers
  nothing between questions. So a piped text that steers the model can change the answer, and
  nothing else.
- **`llmfake`** is a server with set answers, for checks. **`asktest`** asks it what `ask`
  cannot: it stops an answer from another thread, and asks at a place that has changed. Both are
  only in test images.

The parts so far are round 1 of the [assistant
design](../../superpowers/specs/2026-12-23-assistant-design.md). These are planned and
not built: Kokoro's window, keys for paid services, a model on this computer that
Sumi brings itself, reading windows, and actions that a person approves. An app can
already [describe its window](../kami/README.md) when it is asked, but nothing asks yet. Apps
opened from the desktop have no access to `/svc/llm`, except the terminal.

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
for it. NET12 to NET14 cover the certificates of `https`.

The paths are in the [file hierarchy](../../hierarchy.md). The wire format is
`crates/sumi-proto/src/llm.rs`.

Decisions are in the [assistant
design](../../superpowers/specs/2026-12-23-assistant-design.md) and the [plan of round
1](../../superpowers/plans/2026-12-23-assistant-round1-connection.md). The framework
follows the [frameworks
design](../../superpowers/specs/2026-12-20-sumi-frameworks-design.md).
