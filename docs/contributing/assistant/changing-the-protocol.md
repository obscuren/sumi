---
title: Change the protocol of /svc/llm
description: Add or change a message, piece, limit or model setting without breaking a client or sending text to the wrong place.
audience: contributing
subsystem: assistant
topic: changing-the-protocol
status: current
verified_at: "531017063cd468ed471591e28d43b2c7c45ee731"
order: 10
sources:
  - crates/sumi-proto/src/llm.rs
  - crates/sumi-proto/src/tests.rs
  - user-std/llmd/src/
  - frameworks/ai/
  - user-std/tools/src/ask.rs
  - user-std/tools/tests/ask.rs
  - user-std/llmfake/
  - crates/sumi-config/src/tests.rs
  - user-std/appd/src/system.rs
  - user/conf/services-system.conf
  - user/testconf/models.toml
  - xtask/src/net_tools.rs
  - xtask/src/kura.rs
  - xtask/src/image.rs
---

# Change the protocol of /svc/llm

A change here can do harm in two ways that a compiler does not see. An older client can
misread a new message. And text that a person asked can end up on a computer that nobody
told them about, or in a log. Start from the test that pins today's rule. Then follow
the change through every part that carries it.

## Reproduce the current rule

From the repository root, with the pinned toolchain and cached dependencies:

```sh
cargo test --locked --offline -p sumi-proto llm
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p llmd \
    a_question_and_its_answer
```

The first runs the tests of the codec. `the_numbers_are_pinned` has the number and the bytes of
each message that tools need, and `model_fixed_bytes` those of the others. The numbers `0x1a00` to
`0x1a0f` are in no other file of the crate: `cargo test --locked --offline -p sumi-proto
model_ordinals_are_unique` checks that. The second sends `Turn`, `Ask` and `Next` through `Questions`, the part of
`llmd` that decides.

## Find the owner

| Part | Owns |
| --- | --- |
| [`llm.rs`](../../../crates/sumi-proto/src/llm.rs) in `sumi-proto` | The messages, the limits that a client may know, and the text that says in which order they come. **It is the contract.** |
| [`questions.rs`](../../../user-std/llmd/src/questions.rs) in `llmd` | The order, the limits, the times, and the line in the log |
| [`models.rs`](../../../user-std/llmd/src/models.rs) | `/etc/models.toml`, and which addresses may be `http` |
| [`chat.rs`](../../../user-std/llmd/src/chat.rs) | The request to a server, and reading its stream |
| [`worker.rs`](../../../user-std/llmd/src/worker.rs), [`pipe.rs`](../../../user-std/llmd/src/pipe.rs) | One connection to a server, and its pieces |
| [`service.rs`](../../../frameworks/ai/src/service.rs) in `sumi-ai` | The client |
| [`fake.rs`](../../../frameworks/ai/src/fake.rs) | The stand-in. It refuses what can be known without a service, such as a question that is too long. While it has a script it also answers for a model that it does not list: `UnknownModel` and `NoModel` come only when none is left. `Busy`, and `PlaceChanged` for a model that has moved, come only from a script. |
| [`ask.rs`](../../../user-std/tools/src/ask.rs) | What a person is told, and when |
| [`llmfake`](../../../user-std/llmfake/src/lib.rs) | The server of the guest checks |

[How `llmd` works](../../internals/assistant/llmd.md) explains the threads.

## Rules to keep

- **AI1 to AI5** in [the invariants](../../invariants.md#19-models-assistant-round-1).
  Above all: no new way to reach a server that is not in the file, no `http` to another
  address, and no word of a question, an answer or a server in a log.
- **A server's words are made fit to read.** They go through `why` in
  [`lib.rs`](../../../user-std/llmd/src/lib.rs) before they go to a client. A server can
  repeat what it was sent. So if `llmd` ever sends a key, cut the key out there.
- **A status is for a program, and `Failed` is for a person.** Do not add a status for
  something that only a person can act on.
- **The loop never waits.** What can take long belongs to a worker or the helper.
- **The person is told where a question goes before it goes, and it goes there or nowhere.** A
  new client shows the place and sends it along in `Ask` with the model's mark, as `ask` does.
  `llmd` compares both before anything leaves (`CHANGED`).
- **No client learns an address.** The mark is a hash with a key. If `Entry` in `models.rs` gets a
  field that decides where a question goes, `Marks::of` has to take it in. It does not build until
  you have decided.
- **A stopped answer never keeps its user waiting,** but it keeps its place among the four
  until its worker has ended. The memory limit in `services-system.conf` counts on that.
- **No `Debug` shows words** of a call or a result. The derived one would, so `Tool`, `Call` and
  `CallResult` have their own, which gives lengths (`debug_shows_no_words_of_a_call`).
- **Every size has a limit** before memory is used for it, and a limit of the protocol
  is in `llm.rs`.

## Add a message or a kind of piece

1. **A new request** gets the next free number of the block `0x1a00` to `0x1a0f`. An
   older `llmd` answers it with `UNSUPPORTED`, and the question goes on. So a client
   can try it and do without.
2. **A new kind of `Piece`** gets the next number of the first byte. An older client
   refuses the whole piece. So `llmd` sends it only to a client that has shown, with a new
   request, that it knows it. The kinds 4 and 5, `Call` and `BrokenCall`, are the example:
   they go only to a client that sent a `Tool` in the same question. Every other client gets
   the first four kinds, with the bytes that they always had
   (`older_pieces_keep_their_bytes`).
3. **Do not change a message that is there.** A new field at its end is refused by the
   old codec. Make a new request, as `ListDetails` is one for what `Models` has no room for.
   `Models` and `Ask` did change in place, twice on 24 December
   2026. Nothing outside this repository uses them.
4. Write the codec and its tests in `sumi-proto`: a message at its limit, one past it,
   and one cut at every byte.
5. Write the order and the refusals in the text at the top of `llm.rs`. Then add a
   test in `questions.rs` that fails, and the code.
6. Give `sumi-ai` a function, and `Fake` the same answer. `Piece` and `Error` of `sumi-ai` are
   `#[non_exhaustive]`, so a new kind does not break a program. `Piece` of `sumi-proto` is not:
   `sumi-ai` does not build until `read_piece` in `service.rs` handles the new kind.
7. Update the [protocol's
   reference](../../reference/assistant/model-service-protocol.md) and, if a person sees
   a difference, the pages for users and administrators.

## Add a setting or a kind of server

A new key in `/etc/models.toml` belongs in `read_entry` in `models.rs`. Unknown keys are
refused, so an older `llmd` refuses an entry that has the new one. The reasons for a
refusal go to everyone who asks: name the key, and never quote its value. If the key goes to the
server, an entry without it must have the same request as before, byte for byte
(`a_request_has_only_the_settings_that_are_there`).

**A key for a paid service is not such a setting.** Everyone can read the file. The
[design, §4.1](../../superpowers/specs/2026-12-23-assistant-design.md) plans a store of
`llmd`'s own for keys, as a step by itself.

A new `kind` of server is a part of `llmd` beside `chat.rs`. The clients see no
difference but the place.

## Run the checks

```sh
cargo test --locked --offline -p sumi-proto
cargo test --locked --offline -p sumi-config
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p llmd
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p llmfake
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p tools --test ask
cargo test --locked --offline --manifest-path frameworks/Cargo.toml -p sumi-ai
cargo test --locked --offline -p xtask net_tools
```

What a failure tells:

| Failing test | What went wrong |
| --- | --- |
| `plain_http_is_for_this_machine_and_the_qemu_host` | A question could leave the computer without encryption |
| `a_changed_place_is_refused_before_anything_is_sent` | A question can go to another computer than the one that the person was told |
| `another_server_behind_the_same_words_is_refused` | The same, if `place` reads as before |
| `the_mark_says_nothing_of_the_address` | A client can find out a server's address, or that two models share a server |
| `two_answers_a_user_and_four_in_all`, `one_place_stays_for_others` | One user can keep the service from others |
| `the_log_tells_how_an_answer_ended` | The line in the log changed. Check that it has no words. |
| `llmd_logs_no_words` (xtask) | The `fude-net` boot no longer watches the log for words |
| `a_failure_names_the_place` | A person is not told which computer failed, or a redirect was followed |
| `llmd_is_configured` (sumi-config) | The service's view, limits or place in the order changed, or another service got `/svc/llm` |
| `llmd_can_reach_no_window` (sumi-config) | The program that talks to the models got a way to the desktop |
| `only_a_terminal_and_kokoro_get_the_model` (appd) | Another application got `/svc/llm` |
| `the_longest_messages_fit` | A new limit makes a message longer than its buffer |

All of `llmd` but `program.rs` is a library, which these tests use. `program.rs` builds
only for Sumi, so what you change there has no host test. Keep decisions out of it.

Then run the guest checks for `ask`: [the boots and what they must
show](../../engineering/assistant/model-checks.md). They need the owner's go and the
shared QEMU lock. If you change what `ask` or `llmfake` prints, change the steps in
`net_tools.rs` too. For the steps up to `n53.out` no host test compares the two: one with an old
text fails only in the boot. For the later ones `ask_steps_say_what_the_programs_say` (xtask)
compares the list of `ask -l`, the messages for `Busy`, `Stopped` and `PlaceChanged`, and
`llmfake`'s lines with their sources.

## Review

A change of the protocol, the configuration, the addresses or what is logged is **Full**
tier in [AGENTS.md](../../../AGENTS.md): a verifier, a review against the design and a
review of quality. Tell the reviewers which text can now leave the computer that could
not before, even if the answer is none.
