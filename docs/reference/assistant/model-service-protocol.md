---
title: The /svc/llm protocol
description: Order, messages, pieces, statuses, limits and times of the model service.
audience: reference
subsystem: assistant
topic: model-service-protocol
status: current
verified_at: "1f241b9a3e2950979ff54cbdf40e124fd19ea4b5"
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

1. `Turn`, for each turn of the conversation, oldest first.
2. `Ask`, which names a model, and can say where the person was told that it runs.
3. `Next`, once for each piece of the answer, until `End` or `Failed`.

`List` can come between any two requests and changes nothing. Closing the connection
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

Every message starts with the common 16-byte header, explained in the [`/svc/net`
protocol](../networking/net-service-protocol.md#messages). Every reply that is not `OK`
is a header alone. No message carries handles, and `llmd` closes any that a request
has.

In the tables below, a `u64` has eight bytes, little-endian. `str8` is a length in one byte
and then UTF-8, and `str16` a length in two bytes, little-endian, and then UTF-8. A `bool` is one byte, 0 or 1. `List` and
`Next` have no body.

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

## Turn

| Field | Encoding | Meaning |
| --- | --- | --- |
| `role` | u8 | 0 `System` (instructions), 1 `User` (the person), 2 `Assistant` (an earlier answer) |
| `more` | bool | The next `Turn` goes on with this one |
| `text` | str16, at most 32 KiB | UTF-8 on its own |

A longer turn goes in parts: `more` is set on each but the last, all have the same role,
and the text is cut between characters. A turn can be empty and counts all the same.

For example, the user's turn `hi` has the body `01 00 02 00 68 69`.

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

There must be at least one turn before it, and none that is unfinished. `OK` says only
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

`Failed` can have the server's own words. It has no control characters and none of
`is_unseen`. A client still filters what it prints: the text of an answer is not
filtered.

## Statuses

| Status | Reply to | Meaning |
| --- | --- | --- |
| `NOT_FOUND` (−100) | `Ask` | No such model in the file, or no name and the file has no default |
| `CHANGED` (−116) | `Ask` | The model has not the place or the mark that came with the request. Trying again as it is does not help: get the models again, and show the place first, also if it reads the same. |
| `BUSY` (−107) | `Ask` | The user or all users together have too many answers under way |
| `BUSY` | `Turn` | Too many bytes of questions are being sent |
| `INVALID` (−3) | `Turn`, `Ask`, `Next` | The order does not allow it, or a `Turn` passes a limit of the question. Trying again does not help. |
| `BAD_MESSAGE` (−106) | any | The body cannot be read |
| `UNSUPPORTED` (−102) | any other ordinal | `llmd` does not know it. The question goes on. |

Every status but `OK` to `Turn`, `Ask` or `Next` ends the question. What was sent is
dropped, an answer under way is cancelled, and a `Next` that waited gets `INVALID`.
After that, and after `End` or `Failed`, `Turn`, `Ask` and `Next` get `INVALID`. A
refused `List` does not end it.

A client can try again after `BUSY`, on a new connection. After an answer was cancelled the
next question is taken at once, unless all four places are taken. After several cancels,
one soon after the other, `BUSY` can come until their threads in `llmd` have ended.

## Limits

Of one question and its answer, for every client to know (`sumi_proto::llm`):

| Limit | Value | When it is passed |
| --- | --- | --- |
| `TURNS_MAX` | 256 turns; the parts of one count as one | `INVALID` to the `Turn` |
| `QUESTION_MAX` | 256 KiB of text, all roles together | `INVALID` to the `Turn` |
| `ANSWER_MAX` | 256 KiB of text | `End` with `cut_short` |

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
| 60 s after its first `Turn` without an `Ask` | The question. The next `Turn`, `Ask` or `Next` gets `INVALID`. |
| 300 s of waiting for a piece, the first one too | The answer: `Failed`, `PLACE sent nothing for 5 minutes` |
| 300 s without a `Next` | The answer. The next `Next` gets `Failed`, `the answer was not read for 5 minutes`. |

A connection without a `Turn` can wait as long as it likes.

## Growth

A client refuses a kind of `Piece` that it does not know. So a new kind is sent only to
a client that asked for it with a new request.

## Evidence

The host tests of `sumi-proto` and `llmd` check the codec, the order, the limits and
the times. On 24 December 2026 `sumi-ai` and `llmd` spoke the protocol in the `fude-net`
boot on x86 and aarch64, with the code of `f0c657ee`. The boot showed an entry that cannot be used
with its reason, `CHANGED`, and `BUSY` to a third answer. The trouble and the mark have run
on the host only. No boot reaches the times of 60 s and 300 s.
