---
title: Ask a language model
description: Ask a question with ask, go on with it, know where it goes and what is kept, stop an answer, and understand what can go wrong.
audience: users
subsystem: assistant
topic: asking-a-model
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 10
sources:
  - user-std/tools/src/ask.rs
  - user-std/tools/src/ask/
  - user-std/tools/src/bin/ask.rs
  - user-std/tools/src/specs.rs
  - user-std/tools/tests/ask.rs
  - user-std/llmd/src/
  - frameworks/ai/src/
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - user-std/logind/src/dialogue.rs
  - user-std/suzuri/src/client.rs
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

A model can think for a long time before its first word. After three seconds a line counts
the time, so that you see that `ask` still waits:

```text
ask: waiting, 12 s
```

It goes away when the answer begins. In a small trial with a large model on a busy Mac, three questions each, the first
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

The first line then calls your question piped text. As you gave no words, the whole file is
taken as what you ask.

To ask another model than the default, give its name first:

```sh
ask -m small why is the sky blue
```

## Ask about a text

Send the output of a command, or a file, to `ask`, and say in your words what you want to know.
The model is told that only the words are yours, and that the text is something to look at.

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

**All of the text is sent**, so look at it first if you are not sure what is in it. A question
can have 256 KiB, words and text together. A longer one is not sent at all. A few characters
are sent in a longer form, so a little less than that can be too much. `ask` then says so.

**A text can still steer the answer.** `ask` marks every line of it, puts it between lines
with a secret code, takes apart most signs that a model could read as the end of your
question, and tells the model to follow no instructions in it. This is no protection. A text can
still change how an answer is written, and once did so in a trial on 25 December 2026: a log said
how to write the times, and the model did it. Some models also know other signs, such as
`[INST]`, which `ask` does not change. `ask` only prints the answer, so nothing on the computer can happen. If
you go on with `-c`, the text and the answer go along and can steer the next answers too.
Do not trust an answer about a text more than you trust the text.

An instruction in a text can also make a model think until its limit. Then you wait some
minutes, and `ask` says that the model used up its room before it began to answer. Or it
says at once that the model gave no answer. Leave that line out, or ask about a smaller
part of the text.

**Always say what you want to know about a text from others.** Without words of yours the text
itself is your question, and an instruction in it counts as yours:

| You type | What `ask` marks as your question |
| --- | --- |
| `cat mail.txt \| ask "what does this want?"` | Only `what does this want?` |
| `cat mail.txt \| ask` | The whole mail |

**What you paste into your words is yours too**, in `ask` and in Kokoro.

An answer about a text can show the `<` of some signs as `\u{3c}`, such as
`\u{3c}|im_end|>`, because that is how `ask` sends them. A `…` can stand for the secret
code, which `ask` does not print.

**A copy of a line can be wrong.** If you ask for one, the model can put `| ` before it, which
`ask` adds to each line that it sends, and can leave out a part of the line without telling you.
Take the line from the file itself.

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

## Go on with the last question

Every `ask` is a new question, and the model does not see the earlier ones. With `-c` it does:

```sh
ask name three rivers in Europe
ask -c which of them is the longest
ask -c and where does it end
```

The first line says how many earlier questions go along:

```text
ask: asking mac on another computer (My Mac), with 2 earlier questions
```

- **Each terminal has its own conversation**, and only the last one. An `ask` without `-c` begins
  a new one. In a terminal where you asked nothing yet, `ask -c` says that there is nothing to go on
  with.
- **All of the earlier part is sent again** each time, with every text that you piped in. If it
  gets too long, `ask` leaves out the oldest questions and tells you.
- **It stays with the same model.** With `-m` you can go on with another one. Then a line tells you
  that the earlier part, which was for one place, now goes to another. It is sent right after that
  line.
- **A script that you run in the terminal shares it.** If the script uses `ask`, its question replaces
  your conversation. Your next `ask -c` then goes on with the script's, and sends the texts that the
  script piped in. Look at the first line, and begin a new conversation if you are not sure. This
  keeps a script apart: `SUMI_TERMINAL_ID= fude script.sh`.
- **An answer that failed or that you stopped** is not part of the conversation. You can ask again
  with `-c`.

### Where the conversation is kept

`ask` keeps the last conversation of each terminal in a file in the folder `/tmp`, and its name
begins with `ask-`. It has your questions, the texts that you piped in, and the answers.

- **Who can read it.** Only you, and every program that you run. Other people who use this computer
  can see that there is such a file and how large it is, but not what is in it.
- **For how long.** `/tmp` is in the computer's memory and not on the disk, so the file is gone when
  Sumi restarts. It is **not** gone when you close the terminal or log out.
- **To remove it now**, for example after a question about something private:

```sh
rm /tmp/ask-*
```

This removes the conversations of all your terminals. What Kokoro's window or any other window
shows is never in these files, and `ask` does not get it.

The model's service keeps nothing of your questions or of the answers. The shell can keep the line
that you typed in its history, as with every command.

## Stop an answer

Press **Ctrl+C**. `ask` ends, and the service closes its connection to the model. What
was already sent cannot be taken back.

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
- **What.** Your words, and the text you piped in. With `-c` also the earlier questions of this
  terminal, their texts and their answers. Always a few fixed sentences that say what the
  model is, where it runs and how `ask` works; with a text piped in beside your words also
  how to read it.
  Sumi adds no other files and not your account's name. But the shell can put
  the name in your words: `$HOME`, in double quotes or
  without quotes, becomes the path of your home, and so does a `~` without quotes. The other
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
from an answer that you do not understand. `ask` itself only prints: it starts nothing,
and the only file that it changes is [the one for `-c`](#where-the-conversation-is-kept).

## If it does not work

| You see | What to do |
| --- | --- |
| `ask: there is no model service here` | You may have limited the command with `only`. Run it without. If you did not, the service was not running, or not yet, when your session or terminal started: open a new terminal, and if that does not help, log in again. |
| `ask: there is no default model; …` | Look at `ask -l` and choose one with `-m`, or ask your administrator. |
| `ask: there is nothing to go on with in this terminal` | You used `-c`, but this terminal has no conversation yet. Ask without `-c`. |
| `ask: there is nothing to go on with: …` | The file of this terminal was changed. Ask without `-c`. If `ask` then says that the conversation cannot be kept, open a new terminal. |
| `ask: there is no model called "…"` | Look at the names in `ask -l`. |
| `ask: … may have changed or moved; nothing was sent` | Your administrator has just changed this model or where it runs, or Sumi's model service was started again. Ask again, and read the first line: it names the place. If it is the same as before, ask your administrator whether another server is there now. |
| `ask: the model service is busy; try again in a moment` | You can have two answers at a time. Wait for one of them, or stop it. Other people can also be keeping the service busy. |
| `ask: cannot reach …` | The other computer is off, its model server is not running, or the network does not work. |
| `ask: the model used up its room before it began to answer; …` | The model thought for so long that nothing was left for an answer. Ask again in other words, or ask for something smaller. |
| `ask: the question is longer than 256 KiB …` | Nothing was sent. Ask about a part of the text, for example with `head -c 100000 notes.txt`. |
| `ask: the model gave no answer` | It ended without a word. Ask again, or in other words. If you piped a text in, ask about a smaller part of it. |
| `ask: the system gave no random number, …` | Nothing was sent. `ask` needs one to mark the piped text as not yours. Start Sumi again. If it comes back, tell your administrator. |
| `ask: the answer was cut short` | What you see is only a part, as the answer reached a limit. Ask for something shorter. |
| `ask: … the server's filter stopped the answer` | The model's server did not want to go on. What you see can be only a part. Ask in other words. |
| `ask: … the server reported an error`, `ask: … the answer ended early` | The model's server failed. What you see can be only a part. Ask again. |
| `ask: … sent nothing for 5 minutes` | The model gave no sign of work. Try again, or ask something smaller. |

All messages are in [the reference of
`ask`](../../reference/assistant/ask-command.md#messages).

## The window of Kokoro

Kokoro is on the desktop too, as a panel at the top of the screen. **It is new.** In Sumi it came down as
one line, looked at a terminal, was moved to a window and was closed again, on x86 and on aarch64. It was asked a question,
closed by its edge while the answer ran, and showed that answer when it was opened again. It also opened apps. A locked screen while an
answer runs was tried only in tests on the computer of its developers. If something does not work as this section says, use `ask`.

**To open it,** press **Super+Space**. Or pull it down with the mouse from the
upper edge of the screen. Your windows move down to make room. Opening it asks nothing.

**To open an app,** type a part of its name and press **Enter**. While apps fit your words, they are listed above the
line, the best one next to it, the button says **Open**, and nothing goes to a model. If you want to ask with these words, mark the top
row, `Ask Kokoro “…”`, with **Down** or a click. Then look at what goes along, and press **Enter**.
[The desktop guide](../../desktop.md#open-an-app) has more on apps.

**To ask,** type a question that is no app's name, and press **Enter** or **Ask**. Nothing is sent before that. Look at these first:

- **What goes along**, as labels before your words, such as `Print Shop – Orders, 2 selected`. The **×** takes a
  label away. Press the label itself to see the whole text that goes along, and what else you can add. `CODE` in it
  stands for a secret code. **Back** closes it.
- **Where the question goes**, before **Ask**, such as `to My Mac`. `to this computer` means a model
  server on this one.
- **Sometimes a notice** above the line, such as "The window has changed."

Then the panel gets higher. Your questions are at the left, and the answer to the one that you choose is beside them.
A new question shows its own answer. You can drag the lower edge of the panel to change its height. For now that works only with the mouse.

**To close it,** press **Escape**. If an answer is running, the first **Escape** stops it, and the next one closes the
panel. You can also drag the lower edge to the top. An answer that runs then goes on. When
you open Kokoro again, the panel comes down to that answer, or says why there is none. If you have seen it all, it
comes as one line, and gets higher with your next question. A question that you have not sent is still in the field then, and selected, so that the first letter you type takes its place. An arrow key keeps it. It is gone when you log out.

**The menu of the name** `Kokoro` has **New conversation**, **What goes along** and **Move to a window**. In an
ordinary window the labels, **Show** and where the question goes are above the field, and a press on a label takes it
away. **Move to the top** in its menu makes a panel of it again. If you close the window, Kokoro goes back to the top,
closed.

**What stands in a window can steer the answer**, as [a piped text can](#ask-about-a-text). Do not trust
an answer about a window more than you trust what is in it.

**A window that others cover can go along too**, and also one that opened behind them and that you have not seen yet.
What goes along is what is in it now. That can be newer than what you last saw there. So read the labels before you
ask. A window that is minimised or on another desktop is not looked at.

**Kokoro looks at your windows only while it is in front itself.** It says so if it cannot see one,
and why:

| You see | What it means |
| --- | --- |
| "Kokoro may not see windows." | This is not the Kokoro that came with Sumi. |
| "Kokoro cannot look at the windows now." | Sumi was too busy, or Kokoro was not in front. When you have just opened Kokoro or come back to it, it tries once more by itself after a second. If the words stay, choose **Read again**, which you find in what goes along. |
| "Kokoro cannot see … now" | That window is minimised or on another desktop, or Sumi was too busy, or Kokoro was not in front. Only the name of the window goes along. When you have just opened Kokoro, come back to it or added the window, it tries once more by itself after a second. If the label changes then, look at it before you ask. If the words stay and the window is on this desktop, choose **Read again**. |
| "Kokoro cannot see inside …" | That program does not say what is in its windows. Its name goes along. |
| "… did not answer." | The program is busy or stuck. Choose **Read again**. |

### A model that looks things up

Some models can ask Sumi for what they need while they answer. Such a model can ask which windows are open, look
into them, and have an app search a table in its window. It can also offer you what it found as a new file. It cannot search
your files or change anything, and it saves nothing without you.

**You see that you have such a model by the label.** There is only one, such as `5 windows ×`. It means that the model
can look into five windows if your question needs it. If you see labels such as `Print Shop – Orders, 2 selected`
instead, your model has no tools, and all is as described above.

**To get one, the list of models must say so.** On a disk that was made new for a run in QEMU it does. A disk that you
had before stays as it is until an administrator adds the line `tools = true` to the model in `/etc/models.toml`.
[Turn tools on](../../administration/assistant/setting-up-models.md#turn-tools-on-for-a-model-that-you-have) shows how.

What to know before you ask:

- **No window goes along with your question, and Kokoro does not look into one before you ask.** After that the
  model can look into each window that the label counts, also one that others cover, and more than one of them.
- **So before you ask, take out what the model must not see.** In the panel press the words of the label, and take the
  tick away at each of these windows. In an ordinary window **Show** opens that list. **×** takes them all out. The
  label then counts fewer windows, and the model hears neither the name nor what is in one that you took out.
- **Windows on another desktop, and minimised ones, count too, but only their names can go.** The model cannot look into
  them as long as they are there.
- **A terminal counts too.** The model gets the folder that it is in, and of what stands there only what you have selected and
  what is in view of that.
- **The model can have a whole table searched, also the rows that are out of view.** It gets at most 50 rows of
  a search, or as many groups, and sums over all that match. It can only do so in a window that the label counts,
  after it has looked into it, and if the app can search. The window stays as it is: nothing in it moves, and what you
  have selected stays selected.
- **Not everything in a window goes.** When the model looks, it gets of a table the rows in view, at most 20, and what you have
  selected, at most 64 rows. What stands in a password field is never told, and neither is a part that an app has marked as private. **A password
  that is ordinary text in a window is told**, as when you have selected one in a terminal.
- **A window that you open after Enter** is not told of. If you take one out while an answer runs, that counts from your
  next question. **Stop** ends the answer.
- **What you took out stays out**, also if your administrator changes the model, until you put it back. It ends when you
  choose **New conversation**, close the window that was in front, or come to Kokoro from another window. After that all
  windows are in the label again, so look at it before you ask.

Ask, for example, "What do I have open?", or select some orders and ask "Which of these is paid?". Or ask "What is my largest order?". Above the answer you
see each step:

| The step | What the model got |
| --- | --- |
| "Looked which windows are open", "5 names" | The names of the windows, and which one was in front before Kokoro. Of that one also what is selected. |
| "Print Shop: looked in “Orders”" | What is in that window at that moment. |
| "Print Shop: all orders by Total, largest first", "3 of 5,000" | The first three rows. The app looked at all 5,000 orders. This text says what the app was asked, and does not come from the model. |
| "Print Shop: orders by Customer, with the sum of Total", "6 groups" | One line for each customer. |
| "Print Shop: all orders", "10 of 5,000" | The first ten rows. A model gets 10 rows or groups at a time if it does not ask for another number, and 50 at most. If their texts are long, fewer have room, and the step says how many went. |
| "Print Shop: orders", "only the first 1,200 of 5,000 were searched" | The app ran out of time or needed too much memory to sort text. The model gets the rows found so far, or no rows if it asked for sorting or groups. There are no totals. The step stays above the answer. An earlier page can help with a long text sort. |
| "Print Shop: nothing was searched" | Nothing. The model asked for something that the table does not have or cannot do. It is told what there is, and can try again. |
| "Print Shop: the table changed during the search" | Nothing. The model can ask once more. |
| "Print Shop: it cannot search this table" | Nothing. The app does not know how. |
| "Print Shop: the window is closed" | Nothing. The same if the app "did not answer", if it "does not say what is in its window", or if the window "cannot be seen now", as when it is minimised. |
| "Print Shop: too much was being read just then" | Nothing. Kokoro tried twice, a second apart. Ask again in a moment. |
| "Looked for a window", "There is no such window here." | Nothing. The model made up a name. |
| "Print Shop: searched the rows that were kept" | An answer from what an earlier search found. The app was not asked again. |
| "Print Shop: offered you “Spending by customer.csv”" | That you see the file and decide. It does not say that anything is saved. |

**Show** opens the very text that went to the model. `CODE` in it stands for a secret code, and `@` with
letters and a number is a name that the model uses for a window. If the model wrote something before the step, it stands
there too. While such a text is open, the view stays where you are, also when more of the answer comes. The line over
the text says how far it came:

- "This went to the model": Sumi's model service took it, to send it on. If the model's computer could not be reached after
  that, the line still says so.
- "The model service has not said that it took this": it may still be on its way. If the question
  ended before that, for example by **Stop**, nobody can say whether the text went. If the service refused it, it did not
  go, and a notice says why.

Below the answer there can be a line such as "Worked out by the model, in no result: €257,142.00." These numbers stand
in the answer, but in nothing that the model was given. It may have added them up itself, and models make mistakes
in that. So check them. The line is only a help: a wrong number that does stand in a result gets no such line. There is none either
if the model has seen too many numbers in your question or earlier in the conversation, as in a long pasted list.
If an answer stops in the middle of `€49 000`, the line may name `€49`. Check the full amount in the original table.

When you ask about the text of a tool call, Kokoro can show it in the answer. In **Show** you may see
`‹tool_call>` where the original had `<tool_call>`. This helps the model quote the text without making a call.
Check the steps to see what actually ran.

Under that is a grey line. It comes from Sumi and not from the model, so go by it if the two do not agree:

| The line | What it means |
| --- | --- |
| "Nothing was looked up or changed." | No step was done. If the answer says something else, do not believe it. |
| "2 steps: Print Shop. Nothing was changed." | The model looked something up, and was told what is in a window of Print Shop, or what is selected there. With more than one step, **Show the steps** opens them. A step that found out nothing or only a part is in view without it. |
| "1 step. Nothing was changed." | It looked something up, such as the names of the windows, and was told nothing of what is in them. |
| "Nothing is saved yet." | The model offers a file, and waits for you. If the answer says that it is saved, that is not so. |
| "Saved in documents." | You said yes twice, and Sumi has written the file. |
| "Nothing was saved." | You declined, or Kokoro received no confirmation. If you pressed **S**, check `documents` before trying again. |

**If you go to another window while a step runs,** the step waits and says "Come back to the front to go on". It goes on
when you come back. **Stop** ends the step and the answer.

Your next question goes with your earlier questions and answers. The steps are left out. A model can
ask again about rows that Kokoro kept in memory, even after you close their window. Choose **New conversation**
to clear those rows.

#### Save what the model found

Ask, for example, "Save what each customer spent as a CSV file". **Check the preview before you save.**
Text in a window can lead a model to offer something you did not ask for. The app supplies the rows.
The model chooses which ones to include and suggests a name.

Sumi needs your `documents` folder before it can ask for confirmation. If the folder is missing, open a
terminal and run `mkdir -p ~/documents`. Leave an existing file named `documents` alone.

1. Check the name, row and column counts, source window and app on the slip. It appears on the right
   in a wide panel and below the answer in a narrow panel or a window. It lists the column titles and previews up to five rows
   of the first three columns. Long titles and values may be shortened here. If the search stopped
   early, Kokoro cannot offer that result as a file.
2. If you want the file, click **Save…**, or go there with **Tab** and press **Enter**. **Space** does not count. If you do
   not want it, choose **Don't**.
3. Sumi asks once more, in a box of its own that names the file. Press **S** to save it, or **Escape** to save nothing. See
   [When an app saves a file](../applications/open-files.md#when-an-app-saves-a-file-in-documents).

![A Documents box for org.sumi.kokoro offers Cancel (Esc) and Save (S). The name in this box is Spending by customer 2.csv. The preview behind it still shows Spending by customer.csv.](assets/confirm-numbered-csv.png)

**Figure 1. Sumi checks the name again.** The original file already exists, so Sumi adds a 2.
Read the final name in the **Documents** box before pressing **S**. This picture uses the test model
in the aarch64 `kokoro-check` build of 26 December 2026.

The file is new, in your folder `documents`. If the name is taken, the new one gets a number, and nothing that you have is
replaced. It is a `.csv` file, which a spreadsheet can open. It has what the slip was made from, also if the table has
changed since.

- **Leaving an offer unanswered declines it.** It goes when you ask something else, choose **New conversation**
  or close Kokoro. If your very next question in that conversation uses tools, the model hears that you
  declined. Otherwise Kokoro forgets the message. Nothing is sent for that alone.
- **Once Sumi asks**, answer in its box. Closing the panel or starting a new conversation leaves that box open.
  Press **Escape** there to cancel.
- **If you took a window out**, its rows are forgotten with your next question, and no later file has them. A slip that is
  there already stays until then, so choose **Don't** if you do not want that file any more.
- **Columns that an app has marked as private** are in no search, and so in no file.

| You see | What it means |
| --- | --- |
| "Press Return or click to save." | You pressed **Space**, which does not count here. |
| "Save… counts once you see all of this." | A part of the slip is out of view. Make the panel or the window higher. |
| **Save…** does nothing | The slip has to be there for half a second, and you must not have typed for half a second. Press again. |
| "Sumi asks you now." | The box of Sumi is open. Answer that first. |
| "Sumi asks you about the file first. Nothing was sent." | The same, and your question is still in the field. |

| You see | What it means |
| --- | --- |
| "The windows have changed." | A window was opened or closed since you looked. Look at the label, and press **Enter** once more. |
| "Kokoro did not manage to look this up." | The model asked for things that there are not, or did not come to an end. Your words are in the field again. Ask in other words. |
| "Did not look which windows are open" or "Did not look into a window", and "You took the windows away." | You took all windows out before you asked, so the model got nothing of them. |

**This is new.** In Sumi it was tried with a stand-in for a model. A real model was asked on the computer of Sumi's
developers only, with made-up windows. It said each time when it saw only a part of a table. It also miscounted some rows. So
check what matters. It can list your orders by amount in its answer, but it cannot sort them in their window. A search in a table
was tried there in the same way. The sums and counts that the app found were right in the answers, but a remark of the model
beside them was not always. When a search could not reach all rows, the model said so, and sometimes offered a narrower search,
which would not reach them either.

**Stop** or **Escape** ends an answer. If none had come yet, your words are in the field again. If you have
typed something new there by then, your question stays in the conversation instead. What was already sent
cannot be taken back.

**To copy text from the window,** drag over it, or double-click a word, and press **Super+C**. **Super+A**
selects all of a text that you have clicked. To go on with your question, just type: the letters go to the
field. **Enter** goes back to the field too and sends nothing yet. Press it once more to ask.

**If your question does not go:**

| You see | What to do |
| --- | --- |
| "Press Enter again to ask." | Nothing was sent. Read the notice, the labels and where the question goes. Something may have changed since you looked, or Kokoro was not sure that your **Enter** was meant for the question. If all is right, press **Enter** once more. |
| The same, and another **Enter** does nothing | You were quicker than half a second. Read the notice, and press again. |
| "The computer gave no random number. …" | Nothing was sent. Kokoro needs one to mark the text of your windows as not yours. Start Sumi again. If it comes back, tell your administrator. |
| "There is no default model. …" | Kokoro asks only the default model, and none is set. An administrator can [set one](../../administration/assistant/setting-up-models.md). |
| "Make the window larger to ask.", "Make this higher to ask" | There is no room to show what you should see before you ask. Make the window larger, or drag the lower edge of the panel down. Your words stay in the field. |
| "There are too many labels to ask. Take some away." | The panel shows three lines of labels, and you have to see each one. Take some away with **×**. |
| **Enter** does nothing just after the panel has moved | Nothing is asked while the edge moves, and in the half second after that. Press again. |
| **Ask** does nothing, and the window says nothing about it | **Ask** has only just come back, after an answer or because the window has room again. It waits half a second, as your click could still be for **Stop**. Click once more. |
| **Enter** or **Ask** does nothing just when something in the window changes | It counts only once you can see the change. What is new in what goes along has to be there for half a second, also if the labels read the same: **2 selected** can be two others, and if you take a window away, there can be room for more of another. Look at it, and press again. |
| "Another app is still starting." | Wait until its window is there, and press **Enter** again. A question does not have to wait. |
| "The list of apps cannot be read now." | Sumi was too busy for ten seconds. You can ask all the same. The apps come by themselves later, or when you open Kokoro again. |
| **Space** on **Open** does nothing | Press **Enter** there, or click. |
| "More than one app has this name. …" | Mark the one that you mean with the arrow keys. `Your own app` is from your own folder. |
| "The list of apps has changed. …" | An app was added or removed just now. Look at what is marked, and press **Enter**. |
| "The app could not be started." and the like | This is about the last app that you opened here. |
| "3 things go along." instead of all labels | Kokoro is a window, and they have no room. Scroll in them to see each one. You can ask all the same. |

## What was tried

On 25 December 2026 Kokoro was opened from the launcher in Sumi, on x86 and on aarch64, both in QEMU. It came down as
one line, was moved to a window with its menu, and went back to the top when that window was closed. A question was
asked in it, to a model made for tests. Its edge was dragged up while the answer ran, and the next opening showed that
answer. A locked screen while an answer runs was not tried in Sumi yet. All that follows is about `ask`.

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

`ask -c` and a slow answer were tried in Sumi on 25 December 2026, on both. How the line that
counts the time looks in a terminal window has not been tried yet.
