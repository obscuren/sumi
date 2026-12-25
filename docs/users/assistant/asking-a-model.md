---
title: Ask a language model
description: Ask a question with ask, know where it goes, stop an answer, and understand what can go wrong.
audience: users
subsystem: assistant
topic: asking-a-model
status: current
verified_at: "2931d9e5ed6551861f9cd5bfe26cc6ff510f508b"
order: 10
sources:
  - user-std/tools/src/ask.rs
  - user-std/tools/src/bin/ask.rs
  - user-std/tools/src/specs.rs
  - user-std/tools/tests/ask.rs
  - user-std/llmd/src/
  - frameworks/ai/src/
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - user-std/kokoro/src/
---

# Ask a language model

`ask` sends a question to a language model and prints the answer. It is the command of
[Kokoro](../../subsystems/assistant/README.md), Sumi's assistant. You need a terminal or
a console, and an administrator must have [set up a
model](../../administration/assistant/setting-up-models.md).

**The question often goes to another computer.** Read [what is
sent](#what-is-sent-and-where) before you send anything private.

## See which models there are

```sh
ask -l
```

Each line has a model's name, where it runs, and `default` for the one that is asked if
you name none. For example:

```text
mac  another computer (My Mac)  default
small  this computer
```

This asks no model anything. If your administrator listed a model that cannot be used, or
if there is a mistake in the list, a line below the models says why. If nothing is
printed, no model is listed. Your administrator can add one.

## Ask

```sh
ask why is the sky blue
```

First a line says where the question goes. Then the answer comes, bit by bit.

```text
ask: asking mac on another computer (My Mac)
The air scatters blue light more than red light.
```

A model can think for a long time before its first word. `ask` waits and shows nothing
meanwhile. In a small trial with a large model on a busy Mac, three questions each, the first
word came after 8 to 17 seconds with 1 KiB of text along. With 64 KiB it came after about a
minute, almost all of it without any sign of work from the model. After 5 minutes without
such a sign `ask` gives up and says so.

Some characters mean something to the shell, such as `?`, `*`, `'` and `|`. Put the
question in double quotes if it has any of them:

```sh
ask "what does ls -l do?"
```

**`$` and the backtick still work inside double quotes.** The shell puts in a value, or
runs the command and sends what it prints. Put a question that has one of these in single
quotes:

```sh
ask 'what does $HOME mean?'
```

A question in single quotes cannot have a `'` in it. If yours has a `'` and also a `$` or
a backtick, write it in a file, for example with `kibi question.txt`, and send the file:

```sh
ask < question.txt
```

The first line then calls your question piped text.

To ask another model than the default, give its name first:

```sh
ask -m small why is the sky blue
```

## Ask about a text

Send the output of a command, or a file, to `ask`. Your words come first, then the text.

```sh
cat notes.txt | ask "make this shorter"
```

The first line then also says how much text was piped in:

```text
ask: asking mac on another computer (My Mac), with 2140 bytes of piped text
```

**If the command before `ask` fails,** for example because the file is not there, `ask`
still sends your words, without a text. You see it in the first line: it ends after the
place and says nothing of piped text. Press **Ctrl+C** and correct the command.

To ask about Sumi's log, use a console: `bootlog | ask "what failed?"`. A terminal window
of the desktop cannot read the log, so there the question goes out without it.
**Ctrl+Alt+F1** goes to a console, and **Ctrl+Alt+F6** back to the desktop.

**All of the text is sent**, so look at it first if you are not sure what is in it. A
question can have 256 KiB, words and text together. A longer one is not sent at all.

**A text can steer the answer.** It can contain signs that the model reads as the end of
your question, and then words that the model takes for instructions. `ask` only prints the
answer, so nothing else can happen. But do not trust an answer about a text more than you
trust the text.

### Ask every line of a file

In a loop that reads a file, `ask` takes the rest of the file as its text. So this sends
all the other lines with the first question, and then the loop ends:

```sh
while read -r q; do ask "$q"; done < questions.txt
```

Give `ask` an empty input, and each line is a question of its own:

```sh
while read -r q; do ask "$q" < /dev/null; done < questions.txt
```

The file must end with a line end, or the last line is not asked. A `$` or a backtick in
the file is sent as it is.

If a first line tells of piped text that you did not expect, press **Ctrl+C**. What was
already sent cannot be taken back.

## Stop an answer

Press **Ctrl+C**. `ask` ends, and the service closes its connection to the model. What
was already sent cannot be taken back.

## `ask` remembers nothing

Every `ask` is a new question. The model does not see your earlier questions or its
earlier answers. This does not work:

```sh
ask name three rivers in Europe
ask which of them is the longest
```

The second question must say it all: `ask which is longest, the Rhine, the Danube or the
Loire`. Neither `ask` nor the service keeps your questions or the answers. The shell can
keep the line you typed in its history, as with every command.

## What is sent, and where

- **Where.** The line `ask: asking …` tells you, before the question is sent.
  `another computer (…)` means that the question leaves this one. The name in brackets is
  the one that your administrator chose. `this computer` means that the program that gets
  the question runs here. That program could pass it on, and Sumi cannot see that. Ask
  your administrator if it matters.
- **If the model moves.** If your administrator gives the model another place or another server at
  that moment, the question goes nowhere. This holds from the line `ask: asking …` on. For your next
  question the line names the place as it is then. The name in it is the administrator's: Sumi
  cannot check that it is the right one.
- **What.** Your words, and the text you piped in. Sumi adds no files, no earlier
  questions and not your account's name. But the shell can put the name in your words:
  `$HOME`, in double quotes or without quotes, becomes the path of your home, and so does
  a `~` without quotes. The other
  computer can see the network address that you connect from, as any server can.
- **On the way.** A question to another computer goes over `https`, so nobody in between
  can read it. There is one exception. If Sumi runs in a virtual machine, an
  administrator can allow plain `http` to the computer that it runs on.
- **After that.** What the other computer does with the question is up to whoever runs
  it. It may keep it. Ask your administrator.
- **In Sumi's log.** The model's name, how many bytes were asked and answered, how long
  it took and how it ended. Never the words.

## The answer can be wrong

A language model writes text that looks right, and it can be wrong. Do not run a command
from an answer that you do not understand. `ask` itself only prints: it starts nothing
and changes no file.

## If it does not work

| You see | What to do |
| --- | --- |
| `ask: there is no model service here` | You may have limited the command with `only`. Run it without. If you did not, the service was not running, or not yet, when your session or terminal started: open a new terminal, and if that does not help, log in again. |
| `ask: there is no default model; …` | Look at `ask -l` and choose one with `-m`, or ask your administrator. |
| `ask: there is no model called "…"` | Look at the names in `ask -l`. |
| `ask: … may have changed or moved; nothing was sent` | Your administrator has just changed this model or where it runs, or Sumi's model service was started again. Ask again, and read the first line: it names the place. If it is the same as before, ask your administrator whether another server is there now. |
| `ask: the model service is busy; try again in a moment` | You can have two answers at a time. Wait for one of them, or stop it. Other people can also be keeping the service busy. |
| `ask: cannot reach …` | The other computer is off, its model server is not running, or the network does not work. |
| `ask: the model used up its room before it began to answer; …` | The model thought for so long that nothing was left for an answer. Ask again in other words, or ask for something smaller. |
| `ask: the answer was cut short` | What you see is only a part, as the answer reached a limit. Ask for something shorter. |
| `ask: … the server's filter stopped the answer` | The model's server did not want to go on. What you see can be only a part. Ask in other words. |
| `ask: … the server reported an error`, `ask: … the answer ended early` | The model's server failed. What you see can be only a part. Ask again. |
| `ask: … sent nothing for 5 minutes` | The model gave no sign of work. Try again, or ask something smaller. |

All messages are in [the reference of
`ask`](../../reference/assistant/ask-command.md#messages).

## The window of Kokoro

**You cannot use it yet.** Kokoro will have a window on the desktop too. It is built, but no Sumi that you
can start has it, and it cannot see your windows or ask a model there yet. This section says how it works
so far. Until it comes, use `ask`.

You type your question in the field at the bottom, and press **Enter** or **Ask**. Nothing is sent before
that. Above the field stands what you should look at first:

- **Where the question goes**, such as `to mac on another computer (My Mac)`.
- **What goes along**, as labels, such as `Print Shop – Orders, 2 selected ×`. Press a label to take it
  away. **Show** opens the whole text that goes along.
- **Sometimes a notice**, such as "The window has changed."

**Stop** or **Escape** ends an answer. If none had come yet, your words are in the field again. If you have
typed something new there by then, your question stays in the conversation instead. What was already sent
cannot be taken back.

**If your question does not go:**

| You see | What to do |
| --- | --- |
| "Press Enter again to ask." | Nothing was sent. Read the notice, the labels and where the question goes. Something may have changed since you looked, or Kokoro was not sure that your **Enter** was meant for the question. If all is right, press **Enter** once more. |
| The same, and another **Enter** does nothing | You were quicker than half a second. Read the notice, and press again. |
| "Make the window larger to ask." | The window has no room to show what you should see before you ask. Make it larger. Your words stay in the field. |
| **Ask** does nothing, and the window says nothing about it | **Ask** has only just come back, after an answer or because the window has room again. It waits half a second, as your click could still be for **Stop**. Click once more. |
| **Enter** or **Ask** does nothing just when something in the window changes | It counts only once you can see the change. Look at it, and press again. |
| "3 things go along." instead of all labels | They have no room. Scroll in them to see each one. You can ask all the same. |

## What was tried

The window of Kokoro has run in tests on the computer of its developers only, and never in Sumi. All that
follows is about `ask`.

On 24 December 2026 `ask` ran in Fude in Sumi, on x86 and on aarch64, both in QEMU. It
asked a test server with set answers: whole and broken answers, a piped text, **Ctrl+C**,
and a server whose certificate is refused.

On the same day it asked a real model on the Mac that ran QEMU, in Fude on both. Three short
questions were answered in about a second each, one of them about a piped text. **Ctrl+C**
stopped a long answer, and the next question was answered.

The waiting times above are from another trial on that day. There a test program on the Mac asked
the same model, and not `ask`.

The test server was also used for the reasons in `ask -l`, for two answers at a time with a
third one refused, and for a model that has moved. For the last one a test program
asked in place of `ask`.

In a terminal window of the desktop `ask` has not asked a model yet. There it ran without
one, on both, and said that there is no default model. On x86 it also ran without the
service, and said that there is no model service. No run has used `bootlog`
with `ask`.
