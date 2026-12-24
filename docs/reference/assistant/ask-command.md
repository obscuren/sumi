---
title: ask
description: Options, input, output, messages, limits and exit codes of the command ask.
audience: reference
subsystem: assistant
topic: ask-command
status: current
verified_at: "acc89746137f848171070e0df2305a2895864cd7"
order: 10
sources:
  - user-std/tools/src/ask.rs
  - user-std/tools/src/bin/ask.rs
  - user-std/tools/src/specs.rs
  - user-std/tools/tests/ask.rs
  - frameworks/ai/src/
  - user-std/llmd/src/
  - user-std/sumi-tls/src/error.rs
  - fude/src/narrow.rs
---

# ask

`ask` asks a language model one question and prints the answer. It is in `/bin`, and is
the command of [Kokoro](../../subsystems/assistant/README.md), Sumi's assistant. For what
to type when, see [Ask a language model](../../users/assistant/asking-a-model.md).

## Command line

```text
ask [-m NAME] [WORDS]...
ask -l
```

| Option | Meaning |
| --- | --- |
| `-m NAME` | Ask the model `NAME`, not the default |
| `-l` | List the models, and why others cannot be used. Ask nothing. It takes no words and no `-m`. |
| `--help` | Print the options and exit 0 |

The first word ends the options: in `ask what does ls -l do`, `-l` is part of the
question.

## The question

- The words, joined by spaces.
- If standard input is not a terminal, it is read to its end, or to the first byte past
  256 KiB. The question is then the words, an empty line and that input. If there are no
  words, it is the input alone. An empty input adds nothing.
- Bytes of the input that are not UTF-8 become U+FFFD.
- At most 256 KiB of text (`Conversation::MAX_BYTES`). A longer question is not
  sent: `ask` says `ask: the question is longer than 256 KiB` and exits 1. It does not
  wait for the rest of the input.
- Nothing of an earlier question is sent. `ask` keeps nothing.

`ask` gets the list of models first, and again after it has read an input. It sends the
question with the name of the model and the place that the line below gives. If the model
is at another place by then, or another server or model stands behind the same place, `llmd` refuses
the question and no server gets it. `ask` does
not try again by itself.

## Output

**Standard error** gets one line before the question is sent:

```text
ask: asking NAME on PLACE
```

`PLACE` is `this computer` or `another computer (NAME OF THE COMPUTER)`. If text was
piped in, with words or without, the line ends with the size of that text as it was read:

```text
ask: asking NAME on PLACE, with N bytes of piped text
```

For one byte it is `with 1 byte of piped text`. If this line cannot be written, nothing is
sent and the exit code is 1. `2>/dev/null` is no failure to write.

**Standard output** gets the answer and nothing else, as it comes. A newline is added if
the answer does not end in one. That a model is thinking is not shown.

**With `-l`**, standard output gets one line for each model that can be asked, in the
order of the file: its name, its place, and `default` for the default one. Two spaces
separate them. After these comes a line for each entry that cannot be used, with [the
reason](models-file.md#messages). The last line tells what is wrong with the file as a
whole or with its default, if anything is. The exit code is 0 in all these cases.

```text
mac  another computer (My Mac)  default
small  this computer
old: plain http is not allowed for this address
```

If the default is an entry that cannot be used, that is two lines:

```text
bad: plain http is not allowed for this address
the default model, bad, cannot be used
```

If the file cannot be read, its reason is the only line. Nothing is printed if the file is
missing or lists nothing.

**Characters.** Control characters are taken out of everything that is printed, as are
characters that cannot be seen or that change the direction of text
(`sumi_proto::llm::is_unseen`). Joiners and variation selectors, which some scripts and emoji
need, stay, but no more than two in a row (`sumi_proto::llm::seen`). An answer keeps its newlines and tabs, and U+2028 and
U+2029 become newlines.

**What is sent to the model is not changed.** So a text that is piped in can contain signs
that the model reads as the end of the question, such as `<|im_end|>`, and can steer the
answer. This was measured on 24 December 2026 with one server, `mlx-vlm` on a Mac. `ask`
only prints the answer. It runs nothing and changes no file, so a steered answer can do no
more than mislead its reader.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | The whole answer was printed, or the list |
| 1 | It failed, or the answer was cut short, also before its first word |
| 2 | The command line is wrong, or there is nothing to ask |
| 141 | The reader of standard output went away, for example when the answer is piped to `head -1` |

**Ctrl+C** ends `ask`. That closes its connection, and `llmd` then breaks the
connection to the model's server.

## Messages

Each is on standard error. With code 2 the usage follows.

| Message | Meaning |
| --- | --- |
| `ask: -l takes no words and no -m` | Code 2 |
| `ask: there is nothing to ask` | No words, and no input or only blanks. Code 2. |
| `ask: the question is longer than 256 KiB` | Nothing was sent |
| `ask: the question is longer than 256 KiB as text` | The input was short enough as bytes, but not once the bytes that are not UTF-8 were replaced. Nothing was sent. |
| `ask: standard input: WHY` | The input could not be read. Nothing was sent. |
| `ask: standard output: WHY` | The answer could not be written |
| `ask: there is no model service here` | The view has no `/svc/llm`, or `llmd` is not running. Under Fude's `only` it is there only if a folder that is named covers it, such as `/svc`. `only net` does not. |
| `ask: there is no default model; an administrator can set one in /etc/models.toml` | No `-m`, and the file names no default or is not there |
| `ask: there is no model called "NAME"` | `NAME` is not in the file |
| `ask: NAME may have changed or moved; nothing was sent` | The file has another `place`, `address` or `model` for it than when `ask` printed the line before, or `llmd` was started again. No server got anything of the question. The place can read the same as before. |
| `ask: the model service is busy; try again in a moment` | The user has two answers under way, or another [limit of the service](model-service-protocol.md#limits) is reached |
| `ask: the list of models has just changed; try again` | The model was added while `ask` ran. The question was not sent. |
| `ask: the model used up its room before it began to answer; ask in other words, or ask for less` | The answer ended as in the next row, but before there was any text to see. As a rule the model spent its 8192 tokens on thinking. |
| `ask: the answer was cut short` | It reached [a limit](model-service-protocol.md#limits), of `llmd` or of the server (`finish_reason` is `length`) |
| `ask: the model service stopped in the middle` | `llmd` ended |
| `ask: the model service does not answer` | `llmd` gave no reply to a request within 10 s. This does not hold for the answer itself. |
| `ask: this program may not use the model service`, `ask: there is no room for another request to the model service`, `ask: the model service sent …`, `ask: the model service did not accept the request (status N)` | The call to `llmd` failed in another way |
| `ask: WHY` | Any other reason, in the words of the next two tables, or [why the entry in the file cannot be used](models-file.md#messages) |

If a model is not in the list, `ask` sends `llmd` a `?` in place of the question, to
learn the reason. The person's words are never sent to a model that the list does not
have.

### When the server cannot be asked

`PLACE` is `place` from the [file](models-file.md).

| Message | Meaning |
| --- | --- |
| `cannot reach PLACE: Unknown host` | The server's name has no address |
| `cannot reach PLACE: Host name lookup failure` | The name could not be looked up |
| `cannot reach PLACE: Connection refused` | The computer is there, but nothing listens at that port |
| `cannot reach PLACE: Operation timed out` | No connection within 10 s for an address |
| `cannot reach PLACE: No route to host` | The network has no way to it |
| `PLACE: the certificate is …`, `PLACE: the certificate's authority is …`, `PLACE: the certificate expired on DATE` | The same reasons as [`fetch`'s](../networking/network-commands.md#fetch) |
| `PLACE: the secure connection failed: WHY` | Another failure of TLS |
| `PLACE: Operation timed out` | The server was silent for 10 s in the handshake |
| `PLACE: cannot use PATH: WHY`, `PLACE: this system does not know the date, so it cannot check certificates` | Whom to trust cannot be known. [What to do](../../administration/networking/trusted-authorities.md#when-https-refuses-every-site). |
| `PLACE: there is no memory to ask it` | `llmd` could not start a thread |

### When the server is asked for its model

`llmd` asks only if the entry [has no `model`](models-file.md#without-model). After each of
these the question was not sent.

| Message | Meaning |
| --- | --- |
| `PLACE: the server has no model` | Its list is empty |
| `PLACE: the server has several models, so model in /etc/models.toml has to name one` | `llmd` does not choose one |
| `PLACE: the server's list of its models is too long, so model in /etc/models.toml has to name one` | More than `llmd` reads |
| `PLACE: the server's list of its models cannot be read` | It is not in the form that is expected |
| `PLACE: asked for its models, it answered STATUS REASON` | A status that is not 2xx, also a redirect. With `404 Not Found` the server may have no list. |
| `PLACE: asked for its models: WHY` | The connection failed, for example `Operation timed out` |

### When the answer fails

| Message | Meaning |
| --- | --- |
| `PLACE answered STATUS REASON` | A status that is not 2xx, for example `404 Not Found` or `413 Payload Too Large`. A redirect is such a status: it is not followed. |
| `PLACE sent nothing for 5 minutes` | No text and no other sign of work. That the model thinks is one, and so is a comment line in the server's stream. |
| `PLACE: the answer ended early` | The connection closed before the end of the answer, or the server gave it up (`finish_reason` is `abort`) |
| `PLACE: the server's filter stopped the answer` | The server did not let the model go on (`finish_reason` is `content_filter`) |
| `PLACE: the server's answer cannot be read` | It is not in the form that is expected |
| `PLACE: the server reported an error`, or its own words | The server sent an error in place of the answer or in the middle of it, or `finish_reason` is `error` |
| `PLACE: the server sent too much`, `PLACE: the server sent a line that is too long`, `PLACE: the server sent an event that is too long`, `PLACE: the server sent an event with too many parts` | A limit of `llmd` on what it reads |
| `the answer was not read for 5 minutes` | `ask` asked for no more for so long, for example because the program that reads its output waited |

What was printed before a failure stays.

Host tests (`user-std/tools/tests/ask.rs`) check the options, the exit codes and `ask`'s
own messages. On 24 December 2026 the [guest
checks](../../engineering/networking/guest-network-checks.md#the-cases-of-ask) passed on x86
and aarch64 with the code of `f0c657ee`. They include the reason of an
entry with `-l` and the message that the service is busy. The refusal at a
changed place was shown there by the test program `asktest`. From `ask` itself, for a change of
only `address` or `model`, and for the last line of `-l`, it has run on the host only.
