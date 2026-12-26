---
title: Set up the models that people can ask
description: Add a language model to /etc/models.toml, also to a disk that is already there, decide between https and plain http, check it, and undo it.
audience: administration
subsystem: assistant
topic: setting-up-models
status: current
verified_at: "3066bec45927e33dc5da187db9a98cf1bce7c7c1"
order: 10
sources:
  - user-std/llmd/src/models.rs
  - user-std/llmd/src/file.rs
  - user-std/llmd/src/worker.rs
  - user-std/llmd/src/chat.rs
  - user-std/llmd/src/questions.rs
  - user-std/tools/src/ask.rs
  - user-std/sumi-tls/src/
  - user/conf/services-system.conf
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - xtask/src/kura.rs
---

# Set up the models that people can ask

Sumi has no language model of its own. It asks a server that runs one, on this or
another computer. You list the servers in `/etc/models.toml`. The service `llmd`
connects to no other.

- [Add the model server of the computer that runs
  QEMU](#add-the-model-server-of-the-computer-that-runs-qemu), also to a disk that you
  have already
- [Add a server over https](#add-a-server-over-https)
- [Make a model think less](#make-a-model-think-less)
- [Say that a model can use tools, and what it is](#say-that-a-model-can-use-tools-and-what-it-is)
- [What leaves this computer](#what-leaves-this-computer)
- [Take a model out](#take-a-model-out)

## Before you change anything

**Prerequisites.** An account in the `admin` group, and a console or a terminal. To
look at the log you need a console: a terminal window of the desktop cannot read it.
`sudo` asks for your own password in the admin box. The server must have the "chat
completions" interface over HTTP and send its answers as a stream. Many programs that run
language models have it. It must need no key: Sumi cannot send one yet.

**Who is affected.** Everyone who logs in on this computer can ask every model in the
file. There is no list of people per model.

**Risks.** People will send text to the server that you name: questions, logs, whole
files. Whoever runs the server can read and keep it. Add only a server whose owner you
trust with that.

**Check the starting state.**

```sh
cat /etc/models.toml
ask -l
```

If the file is there, save a copy. If it is not, there are no models, and you have
nothing to save.

```sh
sudo cp /etc/models.toml /etc/models.toml.before
```

**When to stop.** Stop if `ask -l` says `ask: there is no model service here`. Then
`llmd` does not run or your session started without it, and no file helps. See [If it
does not work](#if-it-does-not-work).

## Add the model server of the computer that runs QEMU

You run Sumi in QEMU on your Mac, and a model server runs on the same Mac.

**A new run disk has this entry.** `cargo xtask kura-image --run` writes
`/etc/models.toml` with one model, `mac`, for a server on port 8081 of the Mac. If another
program listens there and answers as a model server does, it gets the questions. Remove
the entry if you have no model server.

It also has the lines `tools = true`, `called = "Qwen3.8 27B"` and `effort = "medium"`. They are for that model.
**If your server runs another one, change them,** or take them out: [tools and the
name](#say-that-a-model-can-use-tools-and-what-it-is) are explained below, and so is
[`effort`](#make-a-model-think-less).

**A disk that you made before does not get it,** nor the three lines if it has the entry already. You can add them by hand.

**Do not use this entry on a real computer, or in a virtual machine with another network
than QEMU's own.** There, `10.0.2.2` is an ordinary address, and it can be somebody else's
computer. `llmd` cannot tell the difference, and would send it the questions without
encryption.

1. On the Mac, find out the port of your server, and look at its list of models:

   ```sh
   curl http://127.0.0.1:8081/v1/models
   ```

   With one model in `data`, `llmd` finds the name by itself. With several, or if your
   server has no such list, copy the `id` of the one that you want.

2. In Sumi, open the file. If it is not there, the editor starts with an empty one.

   ```sh
   sudo kibi /etc/models.toml
   ```

3. Write this. Put your port in place of `8081` if it is another.

   ```toml
   default = "mac"

   [model.mac]
   kind = "chat-completions"
   address = "http://10.0.2.2:8081/v1"
   place = "My Mac"
   plain_http = true
   ```

   `10.0.2.2` is how a virtual machine sees the computer that QEMU runs on. The server
   can listen on `127.0.0.1` of the Mac alone, so no other computer needs to reach it.
   `place` is what people see before they ask.

   If you have to [name the model](#when-to-name-the-model), add a line
   `model = "NAME-ON-THE-SERVER"`.
4. Save the file and leave the editor. Nothing has to be restarted: `llmd` looks at
   the file at each question.
5. [Check it](#check-that-it-works).

You can also write the text in a file in your home and copy it. `tee` replaces the whole
file, without asking:

```sh
cat models.toml | sudo tee /etc/models.toml
```

Plain `sudo cp` does not work from a home: a program that `sudo` starts cannot read a
person's files.

## When to name the model

Without `model`, `llmd` asks the server for its list before each question. That is the
right choice for a server with one model: you can change the model there, and the file
still holds.

Write `model` if the server has several models or no list. Take the name exactly as the
list has it. **Some servers call a model by the path of its folder**, such as
`/Users/me/models/some-model`, and know no shorter name. `mlx-vlm` on a Mac does.
With a wrong name such a server can refuse every question, look for the name on the
internet, and drop the model that it had loaded.

## What plain_http allows

Without `https`, everyone on the way can read a question and change an answer. So
`llmd` refuses an `http` address, except in two cases, and only if you write
`plain_http = true` as well:

- **`localhost` and `127.0.0.0/8`:** this computer. `llmd` sends nothing off it, but the
  server there can.
- **`10.0.2.2`:** the computer that QEMU runs on.

**Another person's program can take the place of a server on this computer.** Any
program that has the network may listen on `127.0.0.1`. If your model server is not
running, somebody else's program can take its port. It then gets the questions and can
answer them, and `ask` shows no difference. So on a computer that several people use, do
not use such an address. Use `https`, also for a server on this computer: its certificate
shows that it is the right one. Starting the server with the machine is not enough,
because its port is free whenever it stops. For `https` the server needs a certificate for
the host in `address`, usually from [an authority that you
add](../networking/trusted-authorities.md#add-an-authority). If that is a number such as
`127.0.0.1`, the certificate must list that IP address.

For any other address, also one in your own network, `plain_http = true` does not help.
`ask` then says `plain http is not allowed for this address`. Use `https`.

## Add a server over https

1. Check that Sumi trusts the server's certificate. `fetch` uses the same rules as
   `llmd`. Any answer of the server is good, also `404 Not Found`. A line about the
   certificate is not.

   ```sh
   fetch -o - https://models.example.com/v1/models
   ```

   If your organization has an authority of its own, [add it
   first](../networking/trusted-authorities.md#add-an-authority). `llmd` reads the
   authorities again for each question.
2. Add an entry with `sudo kibi /etc/models.toml`. Each model has its own name.

   ```toml
   [model.office]
   kind = "chat-completions"
   address = "https://models.example.com/v1"
   model = "NAME-ON-THE-SERVER"
   place = "The office server"
   ```

   Leave `model` out if the server has only one. [When to name the
   model](#when-to-name-the-model) says more.

3. To make it the one that is asked if nobody names a model, set `default = "office"` at
   the top of the file, above the first `[model.…]`.

`llmd` does not follow a redirect. Write the address where the server really answers.

**A server that needs a key cannot be used yet.** Do not write a key in the file.
Everyone can read it, and `llmd` refuses an entry with a line that it does not know.

All keys and rules are in [the reference of the
file](../../reference/assistant/models-file.md).

## Make a model think less

Some models think for long before the first word. You can tell the server how the model is
to answer, with up to four lines in its entry. They hold for everyone who asks it, and no
program can choose others.

```toml
[model.mac]
# … the lines that are there already
effort = "low"
```

| Key | Value | What it does |
| --- | --- | --- |
| `effort` | `"none"`, `"low"` or `"medium"` | How hard the model thinks. Without the line the server decides, and many models then think the most. |
| `temperature` | 0 to 2 | How much chance there is in the choice of each word. With 0 it takes the likeliest. |
| `top_p` | above 0, up to 1 | Leaves out the unlikely words: only the likeliest stay that together have this share. |
| `top_k` | 1 to 1000, whole | Only so many of the likeliest words stay. |

**Less thinking is faster, and the answer can be less right.** Try it with questions whose
answers you know. For the other three, take the values that the maker of the model names, or
leave them out: then the server decides.

**Another server can refuse these lines or ignore them.** Not every one knows all four. If it
refuses, `ask` says something like `My Mac answered 400 Bad Request`. If it ignores them,
nothing tells you, but the answers are as slow as before.

**Mind the form.** The word needs quotes: `effort = "low"`. A number has none, and if it has a point,
there is a digit on both sides: `0.8`, not `.8`, `1.` or `0,8`. No key may be there twice. A mistake in
the form stops **every** model, not only this one. Everyone who asks then sees `the list of models
cannot be read at line N`. Correct that line, or go back to the copy that you saved
[before you changed anything](#before-you-change-anything):

```sh
sudo cp /etc/models.toml.before /etc/models.toml
```

After each change, check with `ask -l` and a question. A value in the right form that is not
allowed makes only this model unusable, and `ask -l` says what the key can be, for example
`mac: effort can only be none, low or medium. Leave it out for the most thinking.` It does not show
the values that are good.

**To undo it,** take the lines out again. The next question goes as before. An answer under way
is not changed.

## Say that a model can use tools, and what it is

Two more lines tell programs about the model. Both can be left out.

```toml
[model.mac]
# … the lines that are there already
tools = true
called = "Qwen3.8 27B"
```

| Key | Value | What it does |
| --- | --- | --- |
| `tools` | `true` or `false`, without quotes | Says that the model and its server can call *tools*: a program offers functions, and the model can ask for one in the middle of an answer. Without the line it is `false`. |
| `called` | 1 to 64 letters, in quotes | What the model is, for people. `place` says where it runs, and `model` can be a path that nobody wants to read. |

**`llmd` runs no tool.** It passes the model's call to the program that asked, and that program decides
what happens. A program that offers no tools gets the same answers as before, whatever this line says.
`ask` offers none.

**With tools, more can leave this computer, and a question can become several requests.** The program sends what each call
gave back to the same server, with the next question. In Kokoro's window the model can look into every window that the
person left in the label. Only the names of minimised windows and windows on other desktops can go.
For a table in a window that the model can read, it can also ask for rows outside the view and totals
over all rows. Kokoro can keep search results in memory for later questions in the same conversation.
The model can offer those rows as a new CSV file. Saving needs a press on **Save…** and confirmation in
Sumi's own box. Check `place` and `address` again before you set `tools = true`.

**Set it only if the server can do it.** It must know `tools` in the "chat completions" interface, and
the model must be made for them. `llmd` does not try it out. A server that does not know them can
refuse the question, or ignore them.

### Turn tools on for a model that you have

An entry that was there before Sumi knew tools does not have the line, and nothing adds it. To add it:

1. Save a copy, as [before each change](#before-you-change-anything):

   ```sh
   sudo cp /etc/models.toml /etc/models.toml.before
   ```

2. Open the file with `sudo kibi /etc/models.toml`.
3. Look for the entry of the model that people ask. Kokoro asks the one that `default` names, such as `[model.mac]`.
   Write `tools = true` on a line of its own below that heading, and above the next `[model.…]` if there is one.
4. Save the file and leave the editor. Nothing has to be restarted.
5. Run `ask -l`. The model must be there, and without a reason why it cannot be used.
6. Open Kokoro. Above or before the field there is now one label, such as `5 windows`. [The page for
   users](../../users/assistant/asking-a-model.md#a-model-that-looks-things-up) says what people should know then.

### Check the two lines, or take them out

After the change, `ask -l` must not name the entry as one that cannot be used. A wrong value makes only this
model unusable, for example `mac: tools is neither true nor false` or `mac: called is longer than 64
letters`. **To undo it,** take the lines out.

## Check that it works

```sh
ask -l
ask hello
```

`ask -l` must show the new model, with `default` for the one that you chose. If an entry
cannot be used, it says why. It does not connect to the server.

`ask hello` does. It must print a line such as `ask: asking mac on another computer (My
Mac)`, and then an answer. The first one can take long if the server still has to load
the model.

Then look at what `llmd` logged. Do this on a console, because a terminal window of the
desktop cannot read the log. **Ctrl+Alt+F1** goes to a console, and **Ctrl+Alt+F6** back
to the desktop.

```sh
bootlog | grep llmd
```

A line such as `llmd: mac: 5 bytes, 34 bytes, 3 s, whole` gives the model, the length
of the question, the length of the answer, the time, and how it ended: `whole`, `cut
short`, `cancelled` or `failed`.

## What leaves this computer

| What | When | To whom |
| --- | --- | --- |
| The question, with the text that was piped in | Someone asks a model that is not on this computer | The server in `address`, over `https`, or without encryption to `10.0.2.2` |
| What the server calls the model, and that `llmd` asks, with its version | With each question | The same |
| `effort`, `temperature`, `top_p` and `top_k`, if the entry has them | With each question | The same |
| The tools that a program offers, the model's calls, and what came of them | With each question of a program that offers tools | The same |
| A request for the list of models, with nothing of the question | Before each question, if the entry has no `model` | The same |
| The server's name | It is looked up, and sent when the `https` connection starts | Your DNS server, and the server. Others on the way can read it. |

`llmd` adds nothing else to a question: not the name of the person, not `place` or `called`, and no name
from your file. What a program writes into the question itself is its own matter. It can put `called`
there, for example, so that the model knows what it is. `llmd` sends nothing on its own:
without a question it connects to no server. The server sees the network address of this
computer.

**If you change `address` to another computer, change `place` too.** People see only `place`, and
nothing else tells them that their questions go to another computer now. `llmd` refuses a
question from anyone who was told where it goes before you changed `place`, `address` or `model`:
they have to ask again. But then they read the same words as before if `place` is still the same.

If the address is `localhost` or in `127.0.0.0/8`, `llmd` sends nothing off the computer. But a
server there can be a program that passes the question on. `llmd` cannot know that.

**In the log** are the sizes and times above, and why the file cannot be read. Never a
question, an answer or a server's own words.

**This is a rule for `llmd` only.** Any program with the network can connect to a
model by itself. The file does not stop that. To run a program without the network, use
Fude's `only`.

## Take a model out

Remove its table with `sudo kibi /etc/models.toml`, and change `default` if it named
that model. To go back to your copy:

```sh
sudo cp /etc/models.toml.before /etc/models.toml
```

To allow no model at all, remove the file with `sudo rm /etc/models.toml`. That is
always a safe state.

The change holds from the next question. An answer that is under way goes on to its end.
What was already sent stays with the server.

## If it does not work

| You see | Reason and what to do |
| --- | --- |
| `ask -l` prints nothing | The file is missing, or it has no entry. |
| `the list of models cannot be read at line N` | A mistake in the form, such as a missing quote. No model works until it is corrected. |
| `the default model, NAME, …` | `default` names an entry that is not there or cannot be used. |
| `NAME: …`, from `ask -l` or after `ask: ` | That entry is wrong, and the others work. [What each message means](../../reference/assistant/models-file.md#messages). |
| `ask: there is no default model; …` | Set `default`. |
| `ask: NAME may have changed or moved; nothing was sent` | The entry changed while somebody asked, or `llmd` was started again. They can ask again. |
| `ask: cannot reach PLACE: Connection refused` | The server does not run, or it has another port. |
| `ask: PLACE answered 404 Not Found` | Look at `address`, which often ends in `/v1`, and at the model's name. |
| `ask: PLACE: the server has several models, …` | [Name one](#when-to-name-the-model) with `model`. |
| `ask: PLACE: the server has no model` | Load one in the server, or name it with `model`. |
| `ask: PLACE: asked for its models, it answered 404 Not Found` | Look at `address`. If it is right, the server has no list: name the model. |
| `ask: PLACE answered 401 Unauthorized`, or `ask: PLACE: asked for its models, it answered 401 Unauthorized` if the entry has no `model` | The server needs a key. It cannot be used yet. |
| `ask: PLACE: the certificate …` | [Whom programs trust](../networking/trusted-authorities.md). |
| `ask: there is no model service here`, for everyone | On a console, look at `bootlog \| grep llmd`. `llmd: serving /svc/llm` must be there. `init` starts `llmd` again if it ends. |
| The same, in one session or window | It started while `llmd` was not there. Open a new terminal, and if that does not help, log in again. Login and the desktop do not wait for `llmd`. |
| The same, under `only net` | That does not include the models. |

At most four answers can be under way on the computer, and two for each user. More get
`ask: the model service is busy`. What `sudo` starts counts for `root`, so an
administrator can take all four.

## Evidence and limits

Host tests check the rules of the file, the refusal of `http`, and what is logged. On 24
December 2026 `ask` and `llmd` ran in Sumi on x86 and aarch64, in QEMU, with a test
server: answers, the refusal of a certificate that nobody trusts, the refusal of `http`,
and the lines in the log. Without `llmd`, `ask` said on both that there is no model
service. Login and the desktop worked without it on x86.

The boots also showed the reason of an entry in `ask -l`, two answers at a time with a
third one refused, and the refusal when a place has changed. The refusal when only `address` or
`model` has changed, and what `ask -l` says of a wrong file or a wrong default, have run on the host
only.

**With a real model.** On the same day the entry `mac` was tried on x86 and aarch64, with
an `mlx-vlm` server on the Mac that ran QEMU. `llmd` learned the model's name from the
server. Three questions were answered, and after **Ctrl+C** the server's log said that it
had stopped. The entry was on a test disk, and not on one from `cargo xtask kura-image
--run`.

All questions were asked in Fude, none in a terminal window of the desktop. The checks
read `llmd`'s lines in the boot's output. No run has used `bootlog | grep llmd`.

No run has asked a server on the internet over `https`. `called` has been checked by
host tests only. A question with `tools` ran in `kokoro-check` on x86 and ARM (26 December 2026), with `llmfake` as the
model. No real model has got one from Kokoro in Sumi.
