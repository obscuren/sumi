---
title: "llmd: one loop and a thread for each answer"
description: How the model service answers many clients while it waits for slow servers, and how a cancelled answer ends.
audience: internals
subsystem: assistant
topic: llmd
status: current
verified_at: "531017063cd468ed471591e28d43b2c7c45ee731"
order: 10
sources:
  - user-std/llmd/src/
  - user-std/llmd/Cargo.toml
  - crates/sumi-proto/src/llm.rs
  - user-std/sumi-http/src/
  - user/conf/services-system.conf
  - crates/sumi-config/src/tests.rs
  - user-std/llmfake/tests/llmd.rs
  - docs/superpowers/specs/2026-12-23-assistant-design.md
---

# `llmd`: one loop and a thread for each answer

A language model can think for minutes before its first word, and then send thousands of
small pieces. In that time other people ask questions, somebody presses **Ctrl+C**, and
a server stops without a word. A service that waited for one server would answer nobody
else. A service that read as fast as the server sends would fill its memory for a client
that does not read.

This chapter explains how `llmd` waits for four servers at once and still answers
every client at once, how a slow client holds back a fast model, and what happens when
an answer is cancelled.

**Prerequisites.** You should know threads, a mutex with a condition variable, TCP, and
Sumi's channels and ports ([words used in the
invariants](../../invariants.md#words-used-below)). The [protocol of
`/svc/llm`](../../reference/assistant/model-service-protocol.md) has the messages. The
[`netd` chapter](../networking/netd.md) explains the sockets below `std::net`.

**After reading this chapter you should be able to:**

- say which thread may wait for what, and why the loop may wait for nothing but its
  port;
- follow a piece from the server's socket to the client's reply;
- follow a cancel from the closed channel to the end of the worker, and say when its user
  can ask again;
- find the code and the tests that hold invariants AI1, AI2 and AI4.

## The problem: three things that are slow in their own way

- **The server** is slow to answer. It may never answer.
- **The client** is slow to read. A program can show an answer at the speed of a person,
  or stop.
- **The network service** can be slow to close. Breaking a connection is a call to
  `netd`, and `netd` can be busy.

A service needs an owner for each wait. If two waits share a thread, the slower one
decides for both.

## The model: pull, with a small store between

The simplest design passes each piece on as it comes. Then the client's channel fills if
the client does not read, and somebody must decide what to do with the rest. `llmd`
turns it around: the client asks for each piece with `Next`. This is a *pull* protocol.

Between the server and the client is a store with a fixed size, the *pipe*. If it is
full, the thread that reads from the server waits. It then reads nothing from its
socket, the socket's buffer fills, TCP tells the server to stop, and the server waits
too. So the slowness of the client reaches the model, and no memory grows on the way.
This is called *back pressure*.

## Sumi's design

`llmd` has three kinds of threads.

| Thread | How many | It may wait for |
| --- | --- | --- |
| The loop (`Llmd::serve`) | 1 | Its port, and nothing else |
| A worker (`worker::run`) | 1 for each answer, 4 at most | The server, and room in the pipe |
| The helper (`break_all`) | 1 | `netd`, when it breaks a connection |

```mermaid
flowchart LR
    C[client: ask] -- "Tool, Turn, Ask, Next" --> L[loop]
    L -- "Piece" --> C
    L -- "starts, with the question" --> W[worker]
    W -- "put" --> P[(pipe, 64 KiB)]
    P -- "take" --> L
    W -. "packet: there is a piece" .-> L
    W -- "HTTP or HTTPS" --> S[model's server]
    L -- "cancelled answers" --> H[helper]
    H -- "breaks the connection" --> S
```

**Figure 1. The threads of `llmd`, and what passes between them.** The loop talks to
clients. Each worker talks to one server. The pipe is the only place where pieces wait.
Dotted: a packet to the loop's port, which carries no text.

**`Questions` decides, and the program acts.** `questions.rs` holds the state of every
connection. It makes no system call. The loop hands it what arrives and the time, and
gets back a list of acts: send this reply, start this worker, break this connection, log
this line. So the host tests can run the order, the limits and the times without a
kernel and without waiting for minutes.

A connection is in one of four states:

```mermaid
stateDiagram-v2
    [*] --> Asking: open
    Asking --> Asking: Tool, Turn, Called, Result
    Asking --> Answering: Ask, a model that can be used
    Asking --> Failed: Ask, a model that cannot be used
    Asking --> Over: refused, a changed place, or 60 s
    Answering --> Answering: Next, a piece
    Answering --> Over: last piece, refused, or silent server
    Answering --> Failed: nobody read for 300 s
    Failed --> Over: Next, gets the reason
```

**Figure 2. The states of a connection.** `Failed` keeps a reason until the client asks
for it. From `Over` nothing leads back: another question needs another connection.

### Who owns what

- **The connection to the client** is the loop's. Its key is never used again for
  another client, so it also names the answer.
- **The connection to the server** is the worker's. The pipe has a second handle of the
  same socket, only to break it.
- **A place for an answer** (`Slots`) belongs to the *worker*, not to the client's
  connection. There are four, and one is free again when its worker has ended. So there are
  never more than four workers, even if clients leave faster than workers end.
- **A user's share** of them has two limits. Two answers can be under way. An answer that was
  cancelled no longer counts there, so whoever stops one can ask again at once. But three
  workers is the most, with the cancelled ones that have not ended. So a user who asks and
  stops again and again still leaves one place for others.
- **The bytes of a question** count for the user until it is asked, refused or dropped,
  or until 60 s after its first tool or turn. Without that end, four users could hold all 2 MiB,
  and nobody else could ask.

## A worked example

A person types `ask hello`. The model `mac` runs on another computer and answers `Hello
there.` in two pieces. The client's connection has the key 7. The times are only an
example.

```mermaid
sequenceDiagram
    participant A as ask
    participant L as loop
    participant P as pipe
    participant W as worker
    participant S as server
    A->>L: Turn { User, "hello" }
    L-->>A: OK
    A->>L: Ask { "mac", "My Mac", not here, mark }
    Note over L: reads the file again if it changed,<br/>compares place and mark, takes a slot
    L-->>A: OK
    L->>W: start (0.0 s)
    A->>L: Next
    Note over L: the pipe is empty: remember the Next
    W->>S: connect, POST /v1/chat/completions
    S-->>W: "Hello " (2.8 s)
    W->>P: put: Wake
    W->>L: packet for 7
    L->>P: take
    L-->>A: Text "Hello "
    S-->>W: "there.", stop (3.0 s)
    W->>P: put: Wake
    W->>L: packet for 7
    Note over W: closes the socket
    W->>L: End, and that it has ended
    Note over L: the slot is free, logs<br/>llmd: mac: 5 bytes, 12 bytes, 3 s, whole
    A->>L: Next
    L-->>A: Text "there."
    A->>L: Next
    L-->>A: End { cut_short: false }
```

**Figure 3. One question and its answer.** The first `Next` waits in the loop as a
number, not as a thread.

1. **`Turn` and `Ask`.** `Questions::add` checks the order and the limits and keeps the
   text. `Questions::ask` gets the list of models. `ModelsFile::now` reads the file
   again only if its size or the time of its last change is another one. The model is
   there. `is_at` compares its place with the one in the request, which `ask` has shown to
   the person, and its [mark](#the-same-words-and-another-server) with the one that came with
   the place. If either were another one, the reply would be `CHANGED`, and the question would
   be dropped here. Both are the same, so `Slots::start` takes a slot, and `ask` gives
   `Act::Start`.
2. **The reply comes first.** `OK` to `Ask` is sent before the worker starts. It says
   only that the question was taken. What goes wrong later comes as a piece, in words
   for a person.
3. **`Next` on an empty pipe.** `Questions::next` stores the number of the request and
   returns. The loop goes on to other clients.
4. **The worker** writes the body (`chat::request`) with the [settings of the
   entry](#how-the-model-answers), finds the address, connects, and
   sends it. The entry `mac` has a `model` here. Without one the worker [asks the server
   for it](#a-model-without-a-name) first. `sumi_http::post` then writes what the server
   sends into a `Reader`, which finds the pieces in the stream of events and gives each to
   `Pipe::put`.
5. **`Wake`.** `put` says `Wake` only if the pipe was empty before. Then the worker
   queues one packet. For a piece that joins others in the pipe it queues none, because
   the loop has not taken those yet. A server can send hundreds of thousands of pieces,
   and all workers share the port's queue.
6. **The packet.** `Questions::told` finds the `Next` that waits, takes the piece and
   answers it.
7. **The end.** The last piece does not go through the pipe. The worker returns it, its
   connection is closed, and it comes to the loop together with the news that the worker
   has ended (`Questions::ended`). The slot is freed first, and only then does the
   client learn that the answer is over. So its own answer that is over never makes the
   next question `BUSY`.

### The same words and another server

A person reads `another computer (My Mac)`. An administrator changes only `address` in the file. The
words are still the same, and the next question would go to a server that the person knows nothing
of. `llmd` cannot tell the client the address either, as no client may know it.

So `Models` has a *mark* for each model, a number of 64 bits. The client sends it back in `Ask`.
`Marks::of` in `marks.rs` makes it from all of an `Entry` that decides where a question goes: the
name, both addresses (`Url`: scheme, host, port, path), and `model`. The place is compared
by its words. `plain_http` is not in the mark: with `https` it means nothing, and an `http`
address cannot be used without it.

- **It is a hash with a key.** A client that knew how to compute the mark could try addresses until
  one fits. The key is `std`'s `RandomState`. `std` fills it from the kernel's generator, and its
  hash, SipHash, is made for keys that must stay secret. `std` does not promise that hash for ever:
  whoever moves the toolchain to a `std` with another one has to look here.
- **Nothing is kept.** The same entry has the same mark, also if the file was written anew or could
  not be read for a while. The other way would be to count up a number at each change. That tells
  a client even less, but `llmd` would have to remember every entry that it once gave a number.
- **A restart changes all marks,** as the key is a new one. A client that listed the models before
  it gets `CHANGED`, asks for the list again, and shows the same words once more.
- **0 is no mark.** A client that has only a place sends it, and is refused.

### How the model answers

An entry can say how hard the model thinks and how it chooses its words (`Settings` in
`models.rs`). `chat::request` adds what is there to the body, and nothing for what is not. So an
entry without settings has the same body, byte for byte, as if there were no such keys. That
matters: a server may refuse a key that it does not know, and one that keeps what it has read of a
conversation has to read it all again if its beginning changes.

- **No client can choose them.** `Ask` has no field for them. A person who asks has the model as the
  administrator set it up, in `ask` and in Kokoro alike.
- **A question keeps its own.** `Work` has a copy of the entry, made when the question is taken. If the
  file changes while the worker still connects, the question goes with what was there.
- **They are not in the mark.** They change how the server answers, and not which one it is.
- **A number is kept as thousandths,** a whole number (`Thousandths`). A `f32` for `0.8` would print as
  `0.800000011920929`. As thousandths divided by 1000 in `f64` it prints as `0.8`, and `Entry` can still be compared.
  The price is that a number with more than three digits after the point is refused.

### Tools: calls that come in pieces

A client can offer *tools*: functions that it runs itself, each with a name, a sentence and a schema
of its arguments. The model answers with a *call*, the client runs it and asks again, with the call and
its result behind the conversation. `llmd` only carries all this. It runs nothing, keeps nothing from
one question to the next, and does not look whether arguments make sense.

**A question without tools is as before.** `chat::request` adds the key `tools` only if there are any,
so the body is the same, byte for byte. `chat::Reader` is told whether the question had tools. If not,
it does not look at calls, and an error stays an error.

**To the server.** `Questions::add` checks the order and puts the messages together: `Asked` has the
tools and the entries of the conversation. Three things in the body are worth knowing:

- A call with the number 3 has the `id` `c3`, and its result names it. The number is the client's. The
  server's own `id` is not kept: the next question has the whole conversation anyway.
- A schema is read once to see that it is one JSON object, and then sent **as the client wrote it**.
  Printed from the parsed form its keys would be sorted, and a model reads them in the order they have.
- The tools stand after everything else, and the same tools and settings give the same text each time.

**From the server.** A call comes in fragments, one event for a few letters:

| Event | `index` | `name` | `arguments` | Kept for 0 | Kept for 1 |
| --- | --- | --- | --- | --- | --- |
| 1 | 0 | `look` | | `look`, nothing | |
| 2 | 0 | | `{"window":` | `look`, `{"window":` | |
| 3 | 1 | `windows` | `{}` | the same | `windows`, `{}` |
| 4 | 0 | | `"@abc1"}` | `look`, `{"window":"@abc1"}` | the same |
| 5, the end | | | | becomes call 1 | becomes call 2 |

`Reader::add_to_calls` puts them together by `index`. Each fragment gives a `Thinking`, because a long
call has no text and the client would see no sign of life. The calls themselves are given at the end of
the answer, after all its text. Only then it is known that they are whole.

**A call that cannot be read** gives `BrokenCall` and then `End`, and none of the calls. The client can
tell the model, which often does better the next time. That is so if a call has no name or no index,
passes a limit (16 calls, 32 bytes for a name, 4 KiB for the arguments), or was cut by the end of the body or
of the model's tokens.

**An `error` in the stream is a broken call too, if the question had tools.** Some servers read the
model's calls themselves. If they cannot, they send an error in a stream that began with `200`. Their
words for it differ, so `llmd` does not look at them. It neither passes them on nor logs them. The
price is that another error, such as a server without memory, also looks like a broken call. The
client should therefore give up after a few in a row. A status other than 2xx, a lost connection
and silence are failures as before.

**What a model can do is in the file.** `ListDetails` gives `tools` and `called` of each entry. `llmd`
only tells them. It does not refuse tools for an entry without `tools = true`, and neither key is in
the [mark](#the-same-words-and-another-server), because the server is the same.

### A model without a name

The name in a question must be the server's own. Some servers call a model by the path of
its folder, so an administrator would have to change the file with each model. So `model`
can be left out. Then `only_model` in `worker.rs` asks for the list at `/models` before the
body is written, and takes the name from it if there is exactly one.

- **It has a connection of its own**, closed before the next one is made, so an answer
  still has one connection at a time. A cancel breaks it like the other
  ([below](#cancelling)). It needs care: a broken connection can look like the end of
  the list. The worker looks for the cancel again before it sends the question.
- **`llmd` does not choose.** With no model or several, the question stays here and the
  client is told why. The names are the server's words, so the reason has none of them.
- **Nothing is kept.** The server can have another model at the next question. The price
  is one small request for each.
- **It takes from the same 300 s** of silence as the first piece.

### A packet must not get lost

Step 5 has a price. If the loop's port is full, the packet cannot be queued, and no
other will come for the same piece: the pipe is not empty any more. The client would
wait until the time of silence is over. So `queue_again` tries again until the packet is
in, first after 10 ms, and then with a pause that doubles up to 500 ms. Only a cancelled
answer gives up, because nobody waits for it.

A packet with nothing to take is no error. The loop may have taken the piece already,
when a `Next` came first.

## Cancelling

There is no message for it. The client closes its connection, and the kernel does that
too when a program ends, for example with **Ctrl+C**.

```mermaid
sequenceDiagram
    participant A as ask
    participant L as loop
    participant H as helper
    participant W as worker
    participant S as server
    Note over W: waits in read
    A-xL: the channel closes
    Note over L: Questions::closed: Pipe::cancel,<br/>the user's share is free,<br/>forget the connection
    L->>H: this pipe
    H->>S: shutdown of the socket
    S--xW: the read ends
    Note over W: put is refused, or the read failed
    W->>L: packet, and the end
    Note over L: the slot is free,<br/>llmd: mac: 5 bytes, 6 bytes, 9 s, cancelled
```

**Figure 4. A cancel.** The loop never waits for `netd`: the helper does.

`Pipe::cancel` alone frees a worker that waits for room in the pipe. It does not free
one that waits for the server, because that one sleeps in a read. So the connection has
to be broken from outside. `Pipe` keeps a function for that, and two threads can want
it:

- **The connection is there first.** The worker gave it with `Pipe::connected`. After
  the cancel, the helper takes it with `take_break` and runs it.
- **The cancel is there first.** `take_break` finds nothing. When the worker connects,
  `connected` sees that the answer is cancelled and breaks the connection itself.

Both look at the same state under one lock, so one of the two always sees the other
(`a_cancel_and_a_connection_cannot_miss_each_other`). The lock is never held while the
connection is broken.

The worker also looks for a cancel before and after each step until the question is
sent, also while it asks for a [model's name](#a-model-without-a-name). Looking up a
name (12 s at most) and connecting (10 s for each address) cannot be broken from outside.
A cancel in one of them takes effect when the step is over. Until then the worker keeps its
slot. Its user can still ask the next question at once, because a cancelled answer counts
only as a worker. `BUSY` comes if all four slots are taken, or if the user has three
workers.

## Failure and recovery

- **The server sends nothing for 300 s.** Each piece starts the time again, `Thinking`
  too. A comment line in the stream, such as `: keep-alive`, counts as `Thinking`: some
  servers send nothing else while the model reads a long question. `Questions::tick`
  gives the client `Failed`, cancels, and logs `failed`. This time also holds for a
  worker that is still connecting.
- **The client asks for nothing for 300 s.** The answer is ended, so an open connection
  that nobody uses does not keep a place. The next `Next` gets the reason.
- **There is no memory for a worker.** The client gets `PLACE: there is no memory to ask
  it`. The service goes on.
- **The model has moved, or another server stands behind the same words.** Between the list and the
  question an administrator can change the file. A client that sent the place along gets `CHANGED`,
  before a worker starts. One that sent none is taken at its
  word: the question goes where the model is now.
- **`llmd` ends.** A panic in any thread ends all of it. All connections to clients and
  servers close with it. `ask` says that the service stopped in the middle. `init` starts it again (`restart = always`).
  No question is stored, so none is asked twice.
- **`netd` ends.** The sockets fail, and each worker tells its client. The next question
  makes new ones.
- **The file is wrong.** One wrong entry leaves the others. If the file cannot be read
  as a whole, there are no models at all. The list from before is not used, because an
  administrator may just have taken a server out. The reply to `List` has the reasons for
  both (`models` in `questions.rs`).

## What the server may not do

What comes from a server is not trusted. `chat::Reader` counts it: 256 KiB for a line
and for an event, 1024 parts in an event, 32 MiB for one answer in all, 256 KiB of
text, and the [limits of calls](#tools-calls-that-come-in-pieces). The limit on parts is there because small pieces of JSON become much larger in
memory: 256 KiB of objects with one key each can take up to 33 MB. With the limit, the
worst event took 1.9 MB on a 64-bit host. A list of models (`chat::ModelList`) has the
same two limits, and the name from it at most 4096 bytes. Some servers answer with one JSON
object instead of a stream when something went wrong. Then its `error` is the reason. Without
one the reason is that the answer ended early, and an object that passes a limit has the reason of
that limit, such as `the server sent an event with too many parts`.

A server's own words can come to the client, as the reason for a failure. `why` in
`lib.rs` makes them fit to read: one line, at most 1024 bytes, without control characters
and characters that cannot be seen.

A redirect is not followed. A server in the list could otherwise send a question to one
that is not in it.

What a client sends has limits too. Tools, calls and results count in the same 256 KiB as the turns. A
question has at most 16 tools and 128 calls, and a schema at most 1024 parts. Calls that wait for a
client count in the 64 KiB of the pipe. Otherwise the 64 answers that nobody has read could hold twice
as much.

## What it guarantees

| Rule | Held by | Checked by |
| --- | --- | --- |
| [AI1](../../invariants.md#19-models-assistant-round-1): only addresses in the file | `Work` has the entry's addresses and there is no other source; `refused` and `only_model` in `worker.rs` | `the_question_is_sent`, `a_failure_names_the_place`, `without_one_model_nothing_is_asked` |
| [AI1](../../invariants.md#19-models-assistant-round-1): the server that the person was told of | `is_at` in `questions.rs`, `Marks::of` in `marks.rs` | `a_changed_place_is_refused_before_anything_is_sent`, `another_server_behind_the_same_words_is_refused` |
| [AI1](../../invariants.md#19-models-assistant-round-1): a client learns no address | `Marks::of` in `marks.rs` | `the_mark_says_nothing_of_the_address` |
| [AI2](../../invariants.md#19-models-assistant-round-1): no `http` to other computers but 10.0.2.2 | `read_entry` in `models.rs` | `plain_http_is_for_this_machine_and_the_qemu_host` |
| [AI4](../../invariants.md#19-models-assistant-round-1): no words in the log | `Running::line` in `questions.rs`; `worker.rs` logs nothing; `Debug` of `chat::Entry` shows lengths | `the_log_tells_how_an_answer_ended`, `a_question_with_calls_and_results`, `debug_shows_no_words_of_a_question` |

It does not guarantee that a stopped answer costs the server no more work. `llmd`
closes the connection. What the server does then is its own matter.

## Costs

- **Derived.** In `services-system.conf`, `llmd` may use 16384 frames, 64 MiB. The
  comment there adds up the worst case, about 59 MiB: four answers, 2 MiB of questions
  that are being sent, 64 answers that ended and were not read, the stacks, and the
  allocator's own losses.
- **Measured, on the host only.** The largest question and event with a full pipe took
  5.2 MiB of heap for one answer. No measurement was made in a guest.
- Nothing is reserved. If `llmd` runs out of memory it ends and starts again, and no
  other service depends on it.

## Alternatives considered

- **Each program connects by itself.** Rejected in the [design,
  §3](../../superpowers/specs/2026-12-23-assistant-design.md). The planned assistant
  reads what is in windows. With a service between, the part that reads windows has no
  network, and the part that has the network sees no windows.
- **`netd` enforces the list.** Not possible today: a program has all of `/svc/net` or
  nothing. The design leaves a limit for one address for later. So AI1 is a rule of
  `llmd`'s code.
- **The loop breaks connections itself.** Simpler, but every client would wait while
  `netd` answers. The helper is one small thread.
- **All pieces through the pipe, the last one too.** Then a client could see `End` and
  ask again before the worker had ended, and get `BUSY`.
- **A cancelled answer counts in the share until its worker ends.** That was the first
  version. Whoever pressed **Ctrl+C** while `llmd` looked up a name could then get `BUSY`
  until the look-up was over.

## Summary

In the example, `ask` waited 2.8 s for the first piece, and `llmd` did not wait for it
at all: a number in a table did. Each thread waits for one thing. The pipe between them
is small, and the client empties it, so the slowest part sets the speed. A cancel is a
closed connection, passed on from the client to the server. The user can ask again at once,
and the slot is free when the thread is gone.

**Implementation.** Start with `Questions::request`, `told` and `ended` in
`user-std/llmd/src/questions.rs`. Then `Pipe::put` and `Pipe::cancel` in `pipe.rs`,
`answer` in `worker.rs`, and `Llmd::serve` in `program.rs`.

**Evidence.** The host tests of `llmd` cover the states, the pipe, the reader and the
worker. Those of `llmfake` run the worker against a server on loopback. `program.rs`,
with the port and the threads, has no host test. It ran in the `fude-net` boot on x86 and
aarch64 on 24 December 2026, with the code of `f0c657ee`: pieces, two cancels with
**Ctrl+C**, failures, the lines in the log, a changed place,
the reason of an entry in the list, and two answers of one user with a third refused. The marks have
run on the host only. `fude-net` also asks a model with all four settings. Tools, one call
and its result also ran in `kokoro-check` on x86 and aarch64 on 26 December 2026, with `llmfake`. On the host
`a_call_and_its_result_go_round` in `llmfake/tests/llmd.rs` goes from the client's
messages to the server and back, twice.

**Further reading.**

- RFC 9112, HTTP/1.1.
- [Server-sent events](https://html.spec.whatwg.org/multipage/server-sent-events.html),
  the form of the stream.
- [The /svc/llm protocol](../../reference/assistant/model-service-protocol.md) and
  [`/etc/models.toml`](../../reference/assistant/models-file.md).
- [Check asking with the fake model and a real
  one](../../engineering/assistant/model-checks.md).
