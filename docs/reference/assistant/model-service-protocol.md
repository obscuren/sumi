---
title: The /svc/llm protocol
description: Order, messages, tools, pieces, statuses, limits and times of the model service.
audience: reference
subsystem: assistant
topic: model-service-protocol
status: current
verified_at: "51f55d2891c097a5fd9eba06ec61fd8aff75888a"
order: 30
sources:
  - crates/sumi-proto/src/llm.rs
  - crates/sumi-proto/src/header.rs
  - crates/sumi-proto/src/lib.rs
  - crates/sumi-proto/src/tests.rs
  - user-std/llmd/src/
  - frameworks/ai/src/service.rs
---

# The /svc/llm protocol

`llmd` serves this protocol. The codec is `sumi_proto::llm`. Programs in this
repository use it through [`sumi-ai`](../../developers/assistant/using-sumi-ai.md).

## Opening the service

Open `""` on `/svc/llm` (`llm::PATH`) through your view, without the `NODE` flag.
Any program whose view has the path may ask. The user who opens it counts for the
[shares](#limits), and for no right.

| Open | Result |
| --- | --- |
| `""`, no `NODE` flag | A service connection |
| The same, with too many connections | `BUSY` |
| Any other path, or the `NODE` flag | `NOT_FOUND` |
| An open sent on an existing connection | `UNSUPPORTED` |

## Order

A client sends one request and waits for its reply before the next. A connection carries
one question:

1. `Tool`, for each tool that the model may call. Most questions have none.
2. `Turn`, for each turn of the conversation, oldest first. If the model called tools in one of its
   turns, the calls and their results [follow that turn](#calls-and-results-in-a-question).
3. `Ask`, which names a model, and can say where the person was told that it runs.
4. `Next`, once for each piece of the answer, until `End` or `Failed`.

`List` and `ListDetails` can come between any two requests and change nothing. Closing the connection
cancels the question at any time. For another question, open another connection.

The client asks for each piece. So a slow client holds back the model, and no queue
grows.

## Ordinals

The protocol owns the block `0x1a00` to `0x1a0f`.

| Ordinal | Request | Reply on `OK` |
| --- | --- | --- |
| `0x1a00` (`LIST`) | `List` | `Models` |
| `0x1a01` (`TURN`) | `Turn` | The header alone |
| `0x1a02` (`ASK`) | `Ask` | The header alone |
| `0x1a03` (`NEXT`) | `Next` | `Piece` |
| `0x1a04` (`TOOL`) | `Tool` | The header alone |
| `0x1a05` (`CALLED`) | `Called` | The header alone |
| `0x1a06` (`RESULT`) | `CallResult` | The header alone |
| `0x1a07` (`DETAILS`) | `ListDetails` | `ModelDetails` |

Every message starts with the common 16-byte header, explained in the [`/svc/net`
protocol](../networking/net-service-protocol.md#messages). Every reply that is not `OK`
is a header alone. No message carries handles, and `llmd` closes any that a request
has.

In the tables below, a `u16` has two bytes and a `u64` eight, little-endian. `str8` is a length in one byte
and then UTF-8, and `str16` a length in two bytes, little-endian, and then UTF-8. A `bool` is one byte, 0 or 1. `List`,
`Next` and `ListDetails` have no body.

## Models

Three parts, one after the other: the models, the entries that cannot be used, and what is
wrong with the list. The first two have 32 entries at most together, and no name is there
twice.

**The models.** A count in one byte, and then for each model:

| Field | Encoding | Meaning |
| --- | --- | --- |
| `name` | str8, 1 to 32 bytes | What `Ask` calls it |
| `place` | str8, 1 to 64 bytes | The computer it runs on, for a person |
| `here` | bool | It runs on this computer, so the question does not leave it |
| `default` | bool | An `Ask` without a name goes to it. At most one has it. |
| `mark` | u64 | Stands for the server and the model there. Never 0. [What it tells](#the-mark). |

**The entries that cannot be used.** A count in one byte, and then for each entry:

| Field | Encoding | Meaning |
| --- | --- | --- |
| `name` | str8, 1 to 32 bytes | Its name in the file |
| `why` | str16, 1 to 1024 bytes | Why it cannot be asked, for a person. It says which entry it is about. |

**The trouble.** A `bool`, and if it is 1, a str16 of 1 to 1024 bytes for a person. It is
what is wrong with the file as a whole or with its default, or that an entry has a name
that is not allowed, or that there are more entries than fit. Only the weightiest is told. If
the default is an entry that cannot be used, the trouble says only that, with its name, as the
reason stands with the entry. If the entry has no room in the list, or a name that is not allowed,
the trouble is the reason. A name that is not allowed is not repeated.

If the file cannot be read, both lists are empty and the trouble says why. If it is
missing, all three parts are empty.

### The mark

The mark is another one if the entry's `address` or `model` in the file has another meaning, and
after `llmd` was started again. Then the same `place` can stand for another server. It is the same
if the file was only written anew. It tells nothing else: a client cannot find out an address from
it, or see that two models have the same server. Do not show it, and do not keep it longer than the
list that it came with.

The longest list has 34,933 bytes with its header (`LIST_MAX`), more than the longest piece. So
a client needs room for `REPLY_MAX`.

## ModelDetails

The reply to `ListDetails`: what `Models` has no room for. A count in one byte, at most 32, and then
for each model that can be asked, in the order of `Models`:

| Field | Encoding | Meaning |
| --- | --- | --- |
| `name` | str8, 1 to 32 bytes | The `name` in `Models`. No two are the same. |
| `tools` | bool | The administrator says that the model can call tools |
| `named` | bool | A `called` follows |
| `called` | str16, 1 to 64 letters (`char`), only if `named` | What the model is, for a person to read, such as `Qwen3.8 27B` |

It has no entry that cannot be used, and no reason. If the file cannot be read or is missing, it is
empty. The file can change between `List` and `ListDetails`, so go by the names and not by the order.

**`llmd` does not refuse tools for a model without `tools = true`, so the client has to look.** `llmd`
only tells what the [file](models-file.md) says. If a client sends a `Tool` to such a model all the
same, the tools go to its server, which can ignore them or refuse the question.

An older `llmd` replies `UNSUPPORTED`. Then no model has tools.

## Tool

| Field | Encoding | Meaning |
| --- | --- | --- |
| `name` | str8, 1 to 32 bytes | Letters and digits of ASCII, `_` and `-` |
| `text` | str16, at most 1024 bytes | What the tool does, for the model |
| `schema` | str16, at most 8 KiB | Its arguments as a JSON Schema: one JSON object |

`llmd` replies `INVALID` if

- there was a `Turn` already;
- another tool of the question has the same name;
- it is the 17th;
- `schema` is not one JSON object, or has more than 1024 parts (`{`, `[` and `,`).

It looks at nothing else in the schema and sends it as it is. A name with another letter is
`BAD_MESSAGE`.

`llmd` runs no tool. It gives the model's [calls](#piece) to the client.

## Turn

| Field | Encoding | Meaning |
| --- | --- | --- |
| `role` | u8 | 0 `System` (instructions), 1 `User` (the person), 2 `Assistant` (an earlier answer) |
| `more` | bool | The next `Turn` goes on with this one |
| `text` | str16, at most 32 KiB | UTF-8 on its own |

A longer turn goes in parts: `more` is set on each but the last, all have the same role,
and the text is cut between characters. A turn can be empty and counts all the same.

For example, the user's turn `hi` has the body `01 00 02 00 68 69`.

## Calls and results in a question

A model that calls a tool ends its answer there. The client runs the tool and asks again on a new
connection. The new question has the same tools and turns, and then:

1. a `Turn` of the role `Assistant` with the text of that answer, also if it is empty;
2. a `Called` for each call of the answer;
3. a `CallResult` for each of these calls, in any order;
4. more turns, if there are any, or `Ask`.

`Called`:

| Field | Encoding | Meaning |
| --- | --- | --- |
| `number` | u16 | The client's own. No two calls of a question have the same. |
| `name` | str8, 1 to 32 bytes | The tool that the model named, whatever letters it has |
| `arguments` | str16, at most 4 KiB | As the model gave them. They are not checked. |

`CallResult`:

| Field | Encoding | Meaning |
| --- | --- | --- |
| `number` | u16 | That of the call |
| `more` | bool | The next `CallResult` goes on with this one |
| `text` | str16, at most 32 KiB | What came of the call, for the model |

A longer result goes in parts like a turn, all with the same `number`. A result is no turn, and does not
count as one.

`llmd` replies `INVALID` to

- a `Called` that does not come right after a finished turn of the `Assistant` or another `Called` of it;
- a `Called` with the number of an earlier one, the 17th after one turn, or the 129th of the question;
- a `CallResult` without a call of its number after the last turn, or for a call that has its result;
- anything else of the question while a result is unfinished.

It does **not** refuse a call without a result, a call of a tool that the question does not offer, or
calls in a question without tools. The model's server may.

The numbers that `llmd` gives in an answer begin with 1 each time. A client that keeps several answers
has to number their calls anew.

For example, the call 258 of `l` with the arguments `{}` has the body `02 01 01 6c 02 00 7b 7d`.

## Ask

| Field | Encoding | Meaning |
| --- | --- | --- |
| `model` | str8, at most 32 bytes | A name from `Models`, or empty for the default |
| `announced` | bool | A place follows |
| `place` | str8, 1 to 64 bytes, only if `announced` | The `place` that the person was told |
| `here` | bool, only if `announced` | The `here` of that model |
| `mark` | u64, only if `announced` | The `mark` of that model. 0 if the client has none, and then the reply is `CHANGED`. |

A client that has shown a person where the question goes sends that place along. If the
model has another `place`, `here` or `mark` by then, the reply is `CHANGED`, and no server gets
anything of the question. Without a place the question goes wherever the model is.

There must be at least one turn before it, and no turn or result that is unfinished. `OK` says only
that the question was taken. These come as `Failed`, in the first piece:

- a model that is in the file but cannot be used, also as the default;
- a file that cannot be read;
- a server that cannot be reached.

## Piece

The first byte is the kind.

| Kind | Body after it | Meaning |
| --- | --- | --- |
| 0 `Text` | str16, at most 16 KiB | More of the answer |
| 1 `Thinking` | none | A sign of life: the model thinks, or the server sent a comment line in its stream. It can come at any time before the end. What the model thinks is not passed on. |
| 2 `End` | bool `cut_short` | The answer is over. `cut_short`: it is not whole, because it reached a limit, of `llmd` or of the server. |
| 3 `Failed` | str16, at most 1024 bytes | There will be no more, also if some text came. Why, for a person to read. |
| 4 `Call` | the fields of [`Called`](#calls-and-results-in-a-question) | The model calls a tool. `number` counts from 1 in each answer. |
| 5 `BrokenCall` | none | The model tried to call a tool, and the call cannot be read. Only `End` follows. |

**Kinds 4 and 5 come only if the question had a `Tool`.** The calls of an answer come after all its text
and before `End`, at most 16. The client has to check them: the model can name a tool that does not exist, and
its arguments may be no JSON.

`BrokenCall` comes if a call

- has no name, no `index` in the stream, or a name or arguments that are no text;
- has a name of more than 32 bytes or arguments of more than 4 KiB, or is the 17th;
- was cut off, because the server's stream or the model's tokens ended. After the end of the tokens,
  `End` has `cut_short`.

It also comes if the question had tools and the server sent an `error` event in a stream that had begun,
**whatever the event says**.
Some servers say in this way that they could not read a call. The words of the error are dropped. So
a server with another trouble can give `BrokenCall` each time, and a client should not try for ever.
With `BrokenCall` no call of the answer is given, also none that was whole.

A status other than 2xx, a lost connection, a silent server and a `finish_reason` of `error` give
`Failed`, with tools or without.

`Failed` can have the server's own words. It has no control characters and none of
`is_unseen`. A client still filters what it prints: the text of an answer is not
filtered.

## Statuses

| Status | Reply to | Meaning |
| --- | --- | --- |
| `NOT_FOUND` (−100) | `Ask` | No such model in the file, or no name and the file has no default |
| `CHANGED` (−116) | `Ask` | The model has not the place or the mark that came with the request. Trying again as it is does not help: get the models again, and show the place first, also if it reads the same. |
| `BUSY` (−107) | `Ask` | The user or all users together have too many answers under way |
| `BUSY` | `Tool`, `Turn`, `Called`, `CallResult` | Too many bytes of questions are being sent |
| `INVALID` (−3) | all but `List` and `ListDetails` | The order does not allow it, a limit of the question is passed, or a schema is no JSON object. Trying again does not help. |
| `BAD_MESSAGE` (−106) | any | The body cannot be read |
| `UNSUPPORTED` (−102) | any other ordinal | `llmd` does not know it. The question goes on. |

Every status but `OK` ends the question, unless it is `UNSUPPORTED` or the reply to `List` or
`ListDetails`. What was sent is dropped, an answer under way is cancelled, and a `Next` that waited gets
`INVALID`. After that, and after `End` or `Failed`, every request but `List` and `ListDetails` gets
`INVALID`.

A client can try again after `BUSY`, on a new connection. After an answer was cancelled the
next question is taken at once, unless all four places are taken. After several cancels,
one soon after the other, `BUSY` can come until their threads in `llmd` have ended.

## Limits

Of one question and its answer, for every client to know (`sumi_proto::llm`):

| Limit | Value | When it is passed |
| --- | --- | --- |
| `TURNS_MAX` | 256 turns; the parts of one count as one | `INVALID` to the `Turn` |
| `QUESTION_MAX` | 256 KiB: the text of all turns and results, the names and arguments of the calls, and the name, text and schema of each tool | `INVALID` to the message that passes it |
| `TOOLS_MAX` | 16 tools | `INVALID` to the `Tool` |
| `CALLS_MAX` | 16 calls after one turn, and in one answer | `INVALID` to the `Called`; in an answer `BrokenCall` |
| `QUESTION_CALLS_MAX` | 128 calls in a question | `INVALID` to the `Called` |
| `ANSWER_MAX` | 256 KiB of text, without the calls | `End` with `cut_short`, after a `BrokenCall` if a call had begun |

Of `llmd`, which can change without the protocol:

| Limit | One user | All together |
| --- | --- | --- |
| Connections | 16 | 64 |
| Answers under way | 2 | 4 |
| The same, with cancelled ones whose thread has not ended | 3 | 4 |
| Bytes of questions that are sent and not asked yet | 512 KiB | 2 MiB |

`llmd` asks a server for at most 8192 tokens. What the model thinks counts among them
on most servers, so an answer can be cut short well below 256 KiB.

## Times

A client needs no time limit of its own.

| Time | What is ended |
| --- | --- |
| 60 s after its first `Tool` or `Turn` without an `Ask` | The question. The next request but `List` and `ListDetails` gets `INVALID`. |
| 300 s of waiting for a piece, the first one too | The answer: `Failed`, `PLACE sent nothing for 5 minutes` |
| 300 s without a `Next` | The answer. The next `Next` gets `Failed`, `the answer was not read for 5 minutes`. |

A connection without either can wait as long as it likes.

## Growth

A client refuses a kind of `Piece` that it does not know. So a new kind is sent only to
a client that showed with a new request that it knows it, as `Tool` does for `Call` and `BrokenCall`.

## Evidence

The host tests of `sumi-proto` and `llmd` check the codec, the order, the limits and
the times. On 24 December 2026 `sumi-ai` and `llmd` spoke the protocol in the `fude-net`
boot on x86 and aarch64, with the code of `f0c657ee`. The boot showed an entry that cannot be used
with its reason, `CHANGED`, and `BUSY` to a third answer. The trouble and the mark have run
on the host only, and so have broken calls. `ListDetails`, a tool, a call and its result ran in `kokoro-check` on x86
and aarch64 on 26 December 2026. No boot reaches the times of 60 s and 300 s.
