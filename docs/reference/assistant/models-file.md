---
title: /etc/models.toml
description: Keys, address rules, limits, messages and rereading of the file that lists the language models.
audience: reference
subsystem: assistant
topic: models-file
status: current
verified_at: "531017063cd468ed471591e28d43b2c7c45ee731"
order: 20
sources:
  - user-std/llmd/src/models.rs
  - user-std/llmd/src/file.rs
  - user-std/llmd/src/chat.rs
  - user-std/llmd/src/worker.rs
  - user-std/sumi-http/src/lib.rs
  - crates/sumi-proto/src/llm.rs
  - xtask/src/kura.rs
  - xtask/src/image.rs
  - user/testconf/models.toml
---

# /etc/models.toml

The language models that may be asked. `llmd` reads the file and connects to no server
that is not in it. For the steps, see [Set up the models that people can
ask](../../administration/assistant/setting-up-models.md).

## Example

```toml
default = "mac"

[model.mac]
kind = "chat-completions"
address = "http://10.0.2.2:8081/v1"
place = "My Mac"
plain_http = true

[model.office]
kind = "chat-completions"
address = "https://models.example.com/v1"
model = "NAME-ON-THE-SERVER"
place = "The office server"
```

## Keys

At the top of the file:

| Key | Type | Rule |
| --- | --- | --- |
| `default` | text | The name of the model that is asked if a question names none. Optional. |
| `[model.NAME]` | table | One model. `NAME` is 1 to 32 small letters, digits and hyphens. |

In each `[model.NAME]`:

| Key | Type | Rule |
| --- | --- | --- |
| `kind` | text | Required. How the server is spoken to. Only `chat-completions`. |
| `address` | text | Required. The `http` or `https` address where the server's interface starts. `llmd` adds `/chat/completions`, and `/models` for the [list of models](#without-model). A `/` at the end makes no difference. No `?`, `#`, user name or password. |
| `model` | text | Optional. What the server calls the model, for example the path of its folder. It is sent with each question, and cannot be empty. [Without it](#without-model) the server is asked. |
| `place` | text | Required. The computer that the model runs on, in words for the person who asks. At most 64 bytes, and only characters that can be seen. |
| `plain_http` | true or false | Optional, `false` if absent. An `http` address needs `true`. [Only some addresses can be `http`](#plain_http). |
| `effort` | text | Optional. How hard the model thinks: `none`, `low` or `medium`. [How the model answers](#how-the-model-answers). |
| `temperature` | number | Optional. 0 to 2, with at most 3 digits after the point. |
| `top_p` | number | Optional. Above 0 and up to 1, with at most 3 digits after the point. |
| `top_k` | whole number | Optional. 1 to 1000. |
| `tools` | true or false | Optional, `false` if absent. The model and its server can call tools. [What the model is](#what-the-model-is). |
| `called` | text | Optional. What the model is, for a person, such as `Qwen3.8 27B`. 1 to 64 letters, not only spaces, and only characters that can be seen. |

**There is no key for a password or an API key.** Any other key is an error, so that
nobody believes that one in this file is used, or safe: everyone can read the file.

## Without model

If an entry has no `model`, `llmd` asks the server for its list before each question, with
`GET` at `address` and `/models`. The question is sent only if the list names exactly one
model, and with that name. Nothing is kept for the next question.

The list is a JSON object. `data` must be an array with one object, whose `id` is a text
that is not blank. Everything else in it is ignored.

The request holds nothing of the question. It goes to the same server under the same rules:
`https` or an allowed `http` address, the same trust, no redirect. A list of more than
256 KiB or 1024 parts (`{`, `[` and `,`) and an `id` of more than 4096 bytes are refused.
The [messages](ask-command.md#when-the-server-is-asked-for-its-model) are with those of
`ask`.

An entry with `model` makes no such request.

## plain_http

`https` is needed for every address but these. For them, `http` works if `plain_http =
true` is there too.

| Address | What it is |
| --- | --- |
| `localhost`, `127.0.0.0/8` | This computer. `llmd` sends nothing off it, but the server there can. |
| `10.0.2.2` | In a QEMU virtual machine with QEMU's own network, the computer that it runs on. **On any other network it can be a stranger's computer.** |

Every other `http` address is refused, whatever `plain_http` says. With an `https`
address `plain_http` changes nothing: `https` is used.

`llmd` does not test whether it runs in QEMU.

## How the model answers

`llmd` sends these four with every question to the model, whoever asks. No program can
choose them or ask for others.

| Key | Sent as |
| --- | --- |
| `effort` | `reasoning_effort` |
| `temperature`, `top_p`, `top_k` | The same name |

A key that is absent is not sent, and the server decides. Without all four a request has
only `model`, `messages`, `stream` and `max_tokens`, and `tools` if the program that asks offers some.

A number is sent in one form, however the file writes it: `0.80` as `0.8`, and a
`temperature` or `top_p` of `1` as `1.0`.

There is no `high`. Some models know no such word for the effort and stop at it.
`reasoning_effort` and `top_k` are not known to every server. One that does not know a key
can ignore it, or refuse the question.

`ask -l` does not show the values. A changed value counts from the next question on.

## What the model is

`tools` and `called` are for the programs that ask. `llmd` tells them to each one that wants to know
([`ListDetails`](model-service-protocol.md#modeldetails)), and adds neither to a request.
A program can use `called` in the text that it sends to the model.

**`tools` turns nothing on or off in `llmd`.** `llmd` does not try out whether it is true, and does not
refuse the tools of a program that offers some to a model without it. The program has to look.

`ask` offers no tools, and `ask -l` shows neither key.

## Shown as this computer

`ask` and `sumi-ai` call a model `this computer` if the host in its address is
`localhost` or in `127.0.0.0/8`. For every other one, `10.0.2.2` too, they say `another
computer` and `place`.

## When the file is read

`llmd` looks at the file at each question and each `ask -l`, and reads it again if its
size or the time of its last change is another one. No restart is needed. An answer
under way is not changed.

If `place`, `address` or `model` of an entry changes after a person was told where a question
goes, and before it is sent, `llmd` refuses that question. Only the meaning counts: another order of
the keys, a comment or a `/` at the end of `address` is no change. Capital letters in the host's name
are one. `effort`, `temperature`, `top_p`, `top_k`, `tools` and `called` are no such change: the server is
the same.

- **No file:** there are no models. This is no error.
- **The file cannot be read as a whole:** there are no models. `ask -l`, and whoever asks
  one, is told why. The models of before are not used. `llmd` logs the reason once: `llmd:
  /etc/models.toml: WHY`.
- **One entry is wrong:** the others work. `ask -l`, and whoever asks the wrong one, is
  told why. This is not logged.

## Limits

| Limit | Value |
| --- | --- |
| The file | 64 KiB |
| Models that can be used | 32 |
| `NAME` | 32 bytes |
| `place` | 64 bytes |
| `called` | 64 letters |

## Messages

They come from `ask`, after `ask: `, and from `ask -l`, without it. They quote nothing of
the file but a good name, because everyone who asks can see them.

The whole file:

| Message | Meaning |
| --- | --- |
| `the list of models cannot be read at line N` | The file is no TOML from there on. Two entries of one name, or a key that is there twice, give this too. So does a value in a wrong form: a text without quotes (`effort = low`), or a number such as `0,8`, `.8` or `1.`. **No model can be asked then.** |
| `the list of models has a key that is not known, in line N` | Only `default` and `[model.NAME]` can be at the top |
| `the list of models: model is not a table` | `model` has a value of its own |
| `the list of models is longer than 64 KiB` | |
| `the list of models is not a text in UTF-8` | |
| `the list of models cannot be read: WHY` | Reading failed |

The default:

| Message | Meaning |
| --- | --- |
| `the default model, NAME, is not in the list` | There is no `[model.NAME]` |
| `the default model is not in the list` | The same, and what is there is no possible name |
| `the list of models: default is not a text` | It is something else, such as `1`. A name without quotes is an [error of form](#messages). |
| `the default model, NAME, cannot be used` | Only from `ask -l`, which has the reason in the line of that entry. `ask` itself gives the reason. |
| `NAME: WHY` | The default cannot be used and has no room in the list, so its reason stands here. `WHY` is one of the messages of an entry, below. |

Entries that `ask -l` does not show one by one:

| Message | Meaning |
| --- | --- |
| `the list of models, line N: a model's name is 1 to 32 small letters, digits and hyphens` | `ask -l` tells the first such name only |
| `the list of models has more entries than can be shown` | Only from `ask -l`. It shows 32, the models first. |

`ask -l` gives at most one line of the tables above: the first that holds, in this order:
the whole file, the default, a name, too many entries.

An entry. All start with `NAME: `.

| Message | Meaning |
| --- | --- |
| `KEY is missing` | It is absent or empty |
| `model is empty` | Leave the line out, or write the server's name of the model |
| `KEY is not a text` | It is something else, such as `1`. A text without quotes is an [error of form](#messages), and stops every model. |
| `plain_http is neither true nor false`, `tools is neither true nor false` | `true` and `false` have no quotes |
| `line N has a key that is not known` | |
| `it is not a table of keys` | |
| `kind can only be chat-completions` | |
| `place is longer than 64 bytes` | |
| `place has characters that cannot be shown` | |
| `called is empty` | Also if it has only spaces. Leave the line out, or write what the model is. |
| `called is longer than 64 letters` | |
| `called has characters that cannot be shown` | |
| `address cannot have a ? or a #` | |
| `address is not an http:// or https:// address that can be used` | |
| `an http address needs plain_http = true` | The address may be `http`, but nobody allowed it |
| `plain http is not allowed for this address` | Use `https` |
| `only 32 models can be listed` | |
| `effort can only be none, low or medium. Leave it out for the most thinking.` | Another word, or no text (such as `1`) |
| `temperature can only be a number from 0 to 2, with at most 3 digits after the point` | Also if the number is in quotes |
| `top_p can only be a number above 0 and up to 1, with at most 3 digits after the point` | The same |
| `top_k can only be a whole number from 1 to 1000` | The same, and `20.0` is not whole |

## Where a file comes from

| Disk | `/etc/models.toml` |
| --- | --- |
| A new one from `cargo xtask kura-image --run` | One entry, `mac`, for a server on port 8081 of the computer that runs QEMU |
| The disks of the login, Doom and `fude-net` test boots | [The test file](../../../user/testconf/models.toml), for `llmfake` |
| The disk of [`kokoro-check`](../../engineering/assistant/model-checks.md#kokoro-check) | `llmfake` twice: as `fake`, and as `calls` with `tools = true` |
| Any other, also every run disk that is already there | None. Nothing adds it later. |

The host tests of `llmd` (`models.rs`, `file.rs`) check the rules and the messages. On 24
December 2026 the `fude-net` boot used the test file on x86 and aarch64, with the code of
`f0c657ee`: an entry with `model`, one without, an `https` server that nobody trusts, and
an `http` address that is refused, also in `ask -l`. The file was changed while `llmd` ran, and
the next request got the new list. The messages about the
whole file and the default have run on the host only. The four keys of [how the model
answers](#how-the-model-answers) came later: `unnamed` has them, and on 26 December 2026 the
`fude-net` boot on aarch64 sent all four. Their refusals have run on the host only, and so has `called`.
`tools = true` was used in `kokoro-check` on x86 and aarch64 on 26 December 2026.
