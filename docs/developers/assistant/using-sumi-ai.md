---
title: Ask a model from a program with sumi-ai
description: Send a conversation, read the answer in pieces, handle each error, and test without a model.
audience: developers
subsystem: assistant
topic: using-sumi-ai
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 10
sources:
  - frameworks/Cargo.toml
  - frameworks/ai/
  - user-std/tools/Cargo.toml
  - user-std/tools/src/ask.rs
  - user-std/tools/src/ask/
  - user-std/tools/src/bin/ask.rs
  - user-std/kokoro/Cargo.toml
  - user-std/kokoro/src/
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-exchange/src/semantics/text.rs
  - user-std/sumi-exchange/src/find.rs
  - user-std/sumi-exchange/src/find/packed.rs
  - crates/sumi-proto/src/llm.rs
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - user-std/appd/src/system.rs
---

# Ask a model from a program with sumi-ai

You have a Rust program in this repository that needs an answer from a language model.
The framework `sumi-ai` sends a conversation to one of the models that the administrator
listed, and gives the answer in pieces as they come.

`sumi-ai` is **private and Experimental**: it is for programs in this repository, and
its interface can change in any version. An app made with `cargo sumi new` cannot use it
as an SDK.

## Requirements

- A program built from this repository. The model service is there on Sumi only. On
  another system the crate builds, and every call to the service is `Error::NoService`.
  Its examples and tests run everywhere.
- `/svc/llm` in the program's view. Console sessions, desktop terminals and what
  `sudo` starts have it. **An app opened from the desktop does not**, and cannot ask for
  it. The desktop makes one exception, for the Kokoro that comes with the system. A service that `init` starts lists it in its `ns` line. Linking the crate gives no
  access.
- An administrator who [set up a
  model](../../administration/assistant/setting-up-models.md). A program cannot add one.

For a program in `user-std`, add this to its `Cargo.toml`:

```toml
[dependencies]
sumi-ai = { path = "../../frameworks/ai" }
```

## Run the example

It uses answers from a script, so it needs neither Sumi nor a model:

```sh
cargo run --manifest-path frameworks/Cargo.toml -p sumi-ai --example one_question
```

It prints:

```text
Asking fake on this computer.
The air scatters blue light more than red light.
```

## Ask a question

This is the main part of the [example](../../../frameworks/ai/examples/one_question.rs):

```rust
use std::io::{self, Write};

use sumi_ai::{Conversation, Error, Models, Piece, Stop, To};

fn ask(models: &impl Models, question: &str) -> Result<(), Box<dyn std::error::Error>> {
    // A question can leave this computer, so say where it goes.
    let list = models.list()?;
    let default = list.models.iter().find(|model| model.default);
    let model = default.ok_or(Error::NoModel)?;
    println!("Asking {} on {}.", model.name, model.place);

    let mut conversation = Conversation::default();
    conversation.system("Answer in one sentence.");
    conversation.user(question);

    let mut stdout = io::stdout();
    // `Announced`: if the model has just moved, the question goes nowhere. A program with a window
    // keeps a clone of the `Stop` for its button.
    for piece in models.ask(To::Announced(model), &conversation, &Stop::new())? {
        match piece? {
            Piece::Text(text) => {
                write!(stdout, "{text}")?;
                stdout.flush()?;
            }
            Piece::End { cut_short } => {
                writeln!(stdout, "{}", if cut_short { " [cut short]" } else { "" })?;
            }
            // `Thinking`, and kinds that a later version adds.
            _ => {}
        }
    }
    Ok(())
}
```

This prints the text as it comes. A real program filters it first
([rule 2](#what-your-program-must-do)).

- **`models`** is `&sumi_ai::Service` in the program, and a `Fake` in its tests. Take
  `&impl Models`, so that both fit.
- **`list`** gives a `Listing`. Its `models` have a name, a place and whether each is the
  default. You never get an address. `unusable` has the entries that cannot be asked, each
  with its name and the reason. `trouble` says what is wrong with the list or its default.
  You can show both to the person as they are.
- **`To`** says which model. `To::Announced(model)` is for a person who was told the place:
  if the model is at another place by now, or another server or model stands behind the same words,
  `ask` gives `PlaceChanged` and no server gets the question. Give it the very `Model` that the
  person saw, and not one from a newer list: the `Model` knows which server was meant, by its
  [mark](#keep-a-conversation-for-a-later-run). `To::Default` and
  `To::Named("mac")` go wherever the model is.
- **`Stop`** ends the question from any thread. Make a new one for each question.
- **`Conversation`** has the program's instructions (`system`), what the person said
  (`user`) and what the model answered (`assistant`).
- **`Answer`** gives pieces until `End` or an error. Then it is over and its connection
  is closed.

## What your program must do

1. **Say where the question goes, before it goes,** and ask with `To::Announced`. `Place`
   prints as `this computer` or `another computer (My Mac)`.
2. **Treat the answer as text from a stranger.** A terminal program takes out the control characters
   with `sumi_ai::visible`. Never run an answer as a command. A text that you put in a question can
   steer the answer. For windows, use a [`Context`](#send-windows-along), and for other texts
   [`with_input`](#send-a-text-from-a-pipe-or-a-file-along). The signs of servers in it, such as
   `<|im_end|>`, are [taken apart](#what-conversation-changes) in any case.
3. **Ask and read on another thread if you have a window.** Reading a piece waits, for
   minutes if the model thinks. `ask` can wait too, up to 10 seconds for each message if the
   service hangs. An `Answer` can also be sent to another thread.
4. **Let the person stop it.** A command needs nothing for it: **Ctrl+C** ends the
   program, and that closes the connection. Dropping the `Answer` cancels too. A window
   needs a `Stop`.

## Stop an answer

Make a new `Stop` for each question, and keep a clone for the button:

```rust
use std::thread;

use sumi_ai::fake::Fake;
use sumi_ai::{Conversation, Error, Models, Piece, Stop, To};

#[test]
fn the_button_ends_a_read_that_waits() {
    // A model that says one word and then nothing more.
    let models = Fake::new().answers_then_waits(vec![Ok(Piece::Text("Well,".into()))]);
    let mut conversation = Conversation::default();
    conversation.user("Why is the sky blue?");

    let stop = Stop::new();
    let button = stop.clone();
    let reader = thread::spawn(move || {
        let answer = models.ask(To::Default, &conversation, &stop)?;
        answer.map(|piece| piece.map(drop)).collect::<sumi_ai::Result<()>>()
    });
    button.stop();
    assert_eq!(reader.join().unwrap(), Err(Error::Stopped));
}
```

- The connection closes at once, whether a thread waits or not, and that cancels the
  question. The thread that asks or reads gets `Error::Stopped`.
- When `stop` returns, nothing more of the question is sent. What was already sent cannot be
  taken back.
- `stop` does not wait for the other thread. A piece that came at the same moment can still
  be given.
- One wait it cannot end: `ask` first opens the program's view, and that takes as long as
  `nsd` needs.
- After the end of an answer `stop` does nothing. A `Stop` stays stopped, so do not use it
  for the next question: that one would not be sent.

## Keep a conversation

Nobody remembers it for you. The service keeps nothing, so each question carries all
that was said. Add the question and its answer yourself:

```rust
use sumi_ai::{Conversation, Model, Models, Piece, Stop, To};

fn answer(
    models: &impl Models,
    model: &Model,
    conversation: &mut Conversation,
    question: &str,
) -> sumi_ai::Result<Option<String>> {
    // A copy, so that a question without an answer leaves nothing behind.
    let mut asked = conversation.clone();
    asked.user(question);
    // The oldest turns go if it is too long. Tell the person if any went. This line is there
    // too if the question then fails.
    let gone = asked.shorten()?;
    if gone > 0 {
        println!("The {gone} oldest messages are not sent any more.");
    }
    let mut text = String::new();
    let mut cut = false;
    // The place that the person was told. All of the conversation goes there.
    for piece in models.ask(To::Announced(model), &asked, &Stop::new())? {
        match piece? {
            Piece::Text(more) => text.push_str(&more),
            Piece::End { cut_short } => cut = cut_short,
            // `Thinking`, and kinds that a later version adds.
            _ => {}
        }
    }
    if text.trim().is_empty() {
        println!("The model gave no answer. Ask in other words, or ask for less.");
        return Ok(None);
    }
    if cut {
        println!("The answer was cut short.");
    }
    asked.assistant(text.as_str());
    *conversation = asked;
    Ok(Some(text))
}
```

This returns the text as the model sent it, so filter it before you show it. If an error
ends the answer, the text that came is dropped, and the conversation is as it was before the
question.

**`End { cut_short: true }` can come without any text.** What a model thinks counts too, so it can
use up all that it may write before its first word. Say so to the person, add no empty turn, and
give them their question back, for example in the field where they typed it. The example returns
`None` then. **An answer can also end well without any text.** Say that the model gave no answer, and never
show it as a finished one.

A conversation can have 256 turns and 256 KiB of text (`Conversation::MAX_BYTES`), the
instructions included. `shorten` keeps the instructions and the last turn.

### Keep a conversation for a later run

A program that ends and goes on later, as `ask -c` does, has no `Model` any more. Keep three things
with the turns, and compare them with the `Model` that you ask then:

- `name` and `place`, in the words that the person was told;
- `mark()`, a number that stands for the server and the model behind them.

If one of them is another, say so before you send what was said earlier. The mark changes if an
administrator changes the entry's address or its `model`, and also when `llmd` was started again. So
say that it *may* be another server. It tells nothing else about the server. If the entry has no
`model` and the server runs another one now, the mark stays the same.

The turns are private. [`terminal.rs`](../../../user-std/tools/src/ask/terminal.rs) shows how `ask`
keeps them in `/tmp`, where other users can make files too.

## Send windows along

A question can be about what is on the screen. A `Context` makes windows into text for the
model:

```rust
use sumi_ai::{Code, Context, Conversation, RULES, Seen};
use sumi_exchange::semantics::Snapshot;

fn question(orders: &Snapshot, words: &str) -> Option<Conversation> {
    // The most important window first. Of the second one only the names go along.
    let context = Context::of(&[
        Seen { app: "Print Shop", title: "Orders", what: Some(orders) },
        Seen { app: "Edit", title: "notes.txt", what: None },
    ]);
    // All that goes along. Show it before you ask.
    println!("{}", context.text());

    // Without a code nothing may go.
    let code = Code::draw(None, &[context.text(), words], &mut sumi_ai::random)?;
    let mut conversation = Conversation::default();
    conversation.system(RULES.with(&code));
    conversation.user(context.question(&code, words));
    Some(conversation)
}
```

`Snapshot` is a window's description of itself. Add `sumi-exchange` to your `Cargo.toml` for it.
`sumi-ai` reads no window: your program needs the right to do that, and most have none.

For the first window, with one row selected, the text begins like this:

```text
From outside CODE:
window "Orders" of app "Print Shop"
selected: 1 of 40
```

So `text()` shows it. In what goes, [the code of the conversation](#draw-a-code) stands for `CODE`.

- **The windows have 64 KiB together** (`Context::MAX_BYTES`). If that is not enough, all that is
  out of sight goes first. Then lines go that are over 1 KiB and over half of the window's room, the
  longest first, until the rest fits, each with `(a long line left out)` in its place. Then the last
  lines go. `cut_short()` says that something is missing, and `no_room()` which windows went only as a
  name. Tell the person.
- **If a window goes away, the others can get more room.** So more of them can go along than the person has
  seen. `parts()` gives the text of each window, to compare with what went before. Compare only texts of
  `Context::of`. `Context::named` gives other names each time, so its parts always differ.
- **Give at most eight windows**, as many as the desktop has. More do not go along.
- **Send `RULES`**, or the model does not know what the signs in the text mean.
- **Every message of the person needs the line `From the user` with the code**, as with `RULES` nothing
  counts as theirs without it. `question` puts it there, also if no window goes along. An earlier question
  goes without its windows as `conversation.user(Context::default().question(&code, earlier))`. An answer
  goes as it was shown, with `conversation.assistant(answer)`.
- **What a window shows can try to give the model orders.** Its texts are in quotes, and
  characters that nobody can see are left out. `<` is written as `\u{3c}`, so a sign such as
  `<|im_end|>` does not end the turn. Signs that begin with another character, such as `[INST]`, are
  not covered. Characters that only look like `"` and `<`, such as U+FF02 and U+FF1C, go as they are,
  and a server that normalises text to NFKC would turn them into the real ones. A model can still be
  fooled. Never do what an answer says without asking the person.
- **`RULES` helps against that, but it is no protection.** A document that contains `(cut short)` can
  still make the model say that something is missing. In a trial on 24 December 2026 one model
  (Qwen3.8 27B, 4 bit, on `mlx-vlm`) was asked 51 questions about windows with orders in them and
  obeyed none, or five with only the first sentence of `RULES`, but that does not show what another
  model or setting does, or what somebody reaches who tries for long. The sentences on whose words are
  whose, and the code in them, are newer than that trial.

### Draw a code

What a window, a file or a pipe says goes to the model as it is. A line `From the user:` in it is not
taken for the person's, because our own lines have a `Code` that is in no text, such as
`From the user K7QD:`, and the rules name it.

- **Ask `Code::draw` before every question.** Give it the code of the question before, everything that goes
  along, and `sumi_ai::random`. Everything is the windows or the piped text, the person's words, and all
  earlier turns with the answers. The old code stays if it is in none of them, and the model's server need
  not read the earlier turns again. Otherwise there is a new one.
- **Write all anew with the code that it gives**: the rules, every earlier question and the new one. So keep
  the words of each question, and not what went.
- **If it gives `None`, send no text of others**, and tell the person why.
- **Never show or log it.** Its `Debug` does not tell it, and `text()` of a `Context` and of the rules have
  `CODE` in its place. A model can repeat it: give every piece of an answer to a `Hiding`, after your filter
  and before you show or keep it, and call its `end` when the answer ends in any way. If `found()` says that
  it was there, give `None` as the old code the next time.
- **Keep it with a conversation only where nobody else can read it.** `secret()` gives the text for that, and
  `Code::kept` takes it back.

```rust
use sumi_ai::{Code, Hiding, Piece};

/// Shows an answer. `false` if the next question needs a new code.
fn show(answer: sumi_ai::Answer, code: &Code) -> sumi_ai::Result<bool> {
    let mut hiding = Hiding::new(Some(code.clone()));
    for piece in answer {
        match piece {
            Ok(Piece::Text(text)) => print!("{}", hiding.push(&sumi_ai::visible(&text))),
            Ok(_) => {}
            Err(why) => {
                print!("{}", hiding.end());
                return Err(why);
            }
        }
    }
    print!("{}", hiding.end());
    Ok(!hiding.found())
}
```

**This is meant to make an order in a text weaker, and is no guarantee.** A text can still change how an
answer is written, and in a trial on 25 December 2026 one of 38 did so. Never let anything that acts
depend on it. [What was tried](../../engineering/assistant/model-checks.md#observations).

## Send a text from a pipe or a file along

Such a text is not what the person said either. `with_input` puts it before their words, with a mark
before each line, and `RULES_FOR_INPUT` tells the model what that means:

```rust
use sumi_ai::{Code, Context, Conversation, RULES_FOR_INPUT, with_input};

fn question(earlier: &str, answer: &str, log: &str, words: &str) -> Option<Conversation> {
    let code = Code::draw(None, &[earlier, answer, log, words], &mut sumi_ai::random)?;
    let mut conversation = Conversation::default();
    conversation.system(RULES_FOR_INPUT.with(&code));
    // This one had no such text. It needs the line that says that it is the person's.
    conversation.user(Context::default().question(&code, earlier));
    conversation.assistant(answer);
    conversation.user(with_input(&code, log, words));
    Some(conversation)
}
```

- **Send the rules as long as one such text goes along**, also an earlier one, and give every question
  the line then.
- **Keep the text and the words apart** if you keep the conversation. The line goes between them.
  Keep the text as `sumi_ai::visible` gives it: that is what goes, and it can be much shorter than
  what came.
- **The text gets longer**: two bytes for each line, and in `Conversation::user` five more for each sign of a
  server. Look at the length after that, with `shorten`.

## What `Conversation` changes

`Conversation::user` and `Conversation::assistant` write the `<` of signs such as `<|im_end|>` and `</think>` as
`\u{3c}`, whoever wrote them. A model's server could read them as its own and end the turn there. The list is
`SIGNS` in [`conversation.rs`](../../../frameworks/ai/src/conversation.rs).

**With tools, call `offer` before adding the first turn.** From then on the replacement is `‹` (U+2039), also
in a tool result, in argument strings and where a quoted sign already begins with `\u{3c}`. This includes the
`function` and `parameter` tags inside a call. A model can turn the older escape back into a real call when
quoting a window. An actual `<` replaced this way takes two extra bytes. Other tags and code stay as they are.

- **This does not make a model safe.** A model can still follow an order in a text of others, or think
  about it until its limit and give no answer. So let nothing happen only because an answer says so.
- **Give the person's own words only as theirs.** `Context::question` and `with_input` do not change
  those.
- **Show the person what they typed**, and not what `turns()` gives.
- **`Conversation::calls` and `result` do the same.** Arguments that are not one JSON object go back as `{}`, and
  a name of a tool only has letters, digits, `_` and `-`, as some servers refuse the whole question otherwise.
- **`Conversation::system` changes nothing.** Put no text from outside into it.

## Let the answer point at things

An answer can say which row or button it means, so that your program can show it there. Make the text
with `Context::named` and read the answer with a `Reader`:

```rust
use sumi_ai::{Code, Context, Conversation, Names, RULES_WITH_NAMES, Reader, Seen, What};

fn question(
    code: &Code,
    windows: &[Seen<'_>],
    earlier: &[&str],
    words: &str,
    random: &mut dyn FnMut() -> [u8; 3],
) -> (Conversation, Names) {
    // All else that the model gets: the earlier questions and answers, and the new words.
    let others = [earlier, &[words]].concat();
    let (context, names) = Context::named(windows, &others, random);
    let mut conversation = Conversation::default();
    conversation.system(RULES_WITH_NAMES.with(code));
    // The earlier turns go here, the answers without their names.
    conversation.user(context.question(code, words));
    (conversation, names)
}

fn show(pieces: &[&str], names: Names) {
    let mut reader = Reader::new(names);
    for piece in pieces {
        reader.push(piece);
        // Draw `reader.reply()` here, as far as the answer has come.
    }
    reader.end();
    let reply = reader.reply();
    for span in &reply.spans {
        if let What::Mark(number) = span.what {
            let target = reply.marks[usize::from(number) - 1];
            let words = &reply.text[span.range.clone()];
            println!("{number}: {words}, in window {}: {:?}", target.window, target.spot);
        }
    }
}
```

In the text each thing then has a name at the end of its line, such as `@kqz12`. The model writes
`North Paper @kqz12 has not paid.` The reader takes the name out and gives a mark for the words before it.

- **Take `random` from the system's source.** The three letters of a name are drawn anew for each
  question, so that no text in a window can hold a name that counts. Whoever can guess them can make
  a file name point at something. On Sumi `sumi_rt::random_get` fills a buffer from it. If that fails,
  use `Context::of`, and not a fixed value. That is for tests only.
- **Give all else as `others`**: the words of the person and all earlier turns. Give the earlier answers
  as they came, `reader.answer()`. They have names of their own, and those may not count again. If the
  person types more after that, ask `names.clash(words)`. If it says yes, call `named` again.
- **A question can go without names.** `names.is_empty()` tells. The answer then has no marks, and
  `RULES` is enough. It is so if 100 draws gave nothing that could be used, or if the windows and
  `others` together hold more than half of all tags.
- **Only what went out has a name.** What `Context` cut has none.
- **Send `RULES_WITH_NAMES`** and not `RULES`. It has not been tried with a real model yet.
- **Filter the pieces before you push them.** The ranges count the bytes of what was pushed.
- **Call `end`**, also if the answer was stopped or cut short. Only then does a name at the very end
  count, and letters that could have become a name are shown.
- **Send the model its earlier answers without the names.** An old name means nothing any more, and the
  model would write it again. `reader.reply().text` has none, but it also lacks the signs of code
  and lists.

A `Reply` has the text without the names and signs, the `marks`, and `spans` that say what the parts of
the text are:

| `What` | What it covers |
| --- | --- |
| `Mark(n)` | The words for thing number `n`: what its line in the window calls it, if that stands right before the name, else one word. In a script without spaces it is at most four letters. It can be empty: show only the number then |
| `Code` | Code between two `` ` `` in one line |
| `Block` | Lines of code between lines with three `` ` ``. One word right behind these signs is taken as the name of the language and is not in the text |
| `Item` | One line of a list, after `- ` or `* `, or with its number `1. `. If a block begins right after that sign, the item goes on to the end of the line on which the block ends |

- **Spans can lie in each other**, for example a mark in an item, or a mark over code. They are sorted by
  where they begin, and the outer one comes first. No two share only a part of their letters: a mark
  that would begin or end within code covers all of that code.
- The same thing has the same number wherever it is named. One window has at most 64 marks. Later names
  are taken out and give none.
- A name that is not in `names` stays as text, and so does every name in code.
- Headings, bold and tables stay the letters that the model wrote.
- While the answer grows, a mark keeps its number. An end that could still become a name is not shown.
- **An open `` ` `` shows the rest of its line as code**, with the names in it as letters, such as
  `@kqz12`. If the line ends without a second `` ` ``, that line changes: the sign is a letter, the names
  go and their marks come.
- Three `` ` `` behind other words begin no block and stay as letters. After a line with an odd number of
  such signs, only signs with a language and nothing else on their line begin one, as others could be the
  end of what looked like a block.
- `read(answer, &names, ended)` does the same for an answer that you have as a whole. It reads all of it
  each time, so use a `Reader` for one that is growing.

**A mark is a hint and no proof.** A window can still talk a model into pointing at the wrong row. Show
marks, and do nothing because of one.

## Let the model call tools

A model that can call tools gets no windows with the question. It gets a list of tools, and asks for what
it needs. `sumi-ai` has the list, the rules for it and the reader of the calls. It runs nothing: your program
does, and it decides what a model may get.

1. **Look whether the model can.** `Model::tools()` is true if the administrator says so. Without it, go on as
   [above](#send-windows-along): the model would not know what to do with a list of tools.
2. **Offer the tools that your program can run,** and give the rules for the same ones:

   ```rust
   use sumi_ai::{About, Code, Conversation, Model, Tools};

   fn begin(model: &Model, code: &Code, question: &str) -> Conversation {
       let tools = Tools::WINDOWS;
       let place = model.place.to_string();
       let about = About { place: &place, called: model.called() };
       let mut conversation = Conversation::default();
       conversation.system(tools.rules(&about, code));
       conversation.offer(tools);
       conversation.user(question);
       conversation
   }
   ```

   `question` is what [`Context::question`](#send-windows-along) makes, with an empty `Context`. A line that
   `now` gives can stand before it, after `Sumi: `.
3. **Take the calls out of the answer.** They come as `Piece::Call` after the text and before `Piece::End`.
   `Piece::BrokenCall` is a call that nobody could read. None of the calls of that answer comes then.
4. **Read each call** with `Request::read(tools, &call)`. An error is the sentence for the model, such as
   `Sumi: look has no argument win. It has: window.`
5. **Give everything back** and ask again: `Conversation::calls` with the text and the calls, and then
   `Conversation::result` for every one of them, also for a call that you did not run.

| Tool | The model asks | `Request` |
| --- | --- | --- |
| `Tools::WINDOWS` | which windows are open | `Windows` |
| `Tools::LOOK` | what is in one window | `Look { window }` |
| `Tools::FIND` | which rows of a table fit, and what they add up to | `Find(FindRequest)` |
| `Tools::SAVE` | a new file with rows that a `find` kept | `Save(SaveRequest)` |

- **Let [`Looking`](#go-on-until-the-model-answers) do steps 3 to 5.** It runs no call that holds the
  code. `Request::read` does not know the code, and an app must never get it.
- **Reading is strict.** An unknown argument, a key that stands twice, a list in quotes and a number in
  quotes are all refused. Nothing is guessed.
- **A `Name` only has the form of a name.** The model can invent one, so look it up among those that you gave
  in this question.
- **Offer the same tools for the whole conversation,** and add only at its end. A server then need not read
  the beginning again.
- **`Conversation::shorten` leaves 128 KiB free for what is looked up** if there are tools. Call it before the first
  time that you ask.
- **The words of the rules and tools were tried with a real model,** but for the first paragraph of the rules.
  `cargo run -q --manifest-path frameworks/Cargo.toml -p sumi-ai --example tools` prints them as JSON, for all three
  tools. Try them again if you change one.

### Go on until the model answers

A model looks at what it got, and often asks for more. `Looking` does steps 3 to 5 for you, again and again. It
hears the pieces, says what to run, writes the results into the conversation and says when to ask again. It has no
window, no thread and no clock.

```rust
use sumi_ai::{Code, Conversation, Ended, Looking, Models, Next, Outcome, Request, Stop, To, Tools};

fn look_up(
    models: &impl Models,
    question: Conversation,
    tools: Tools,
    code: &Code,
    stop: &Stop,
    mut run: impl FnMut(Request) -> Outcome,
) -> (Ended, String) {
    let (mut looking, mut next) = Looking::begin(question, tools, code);
    loop {
        next = match next {
            Next::Ask(conversation) => match models.ask(To::Default, &conversation, stop) {
                Ok(answer) => {
                    let mut next = Next::Wait;
                    for piece in answer {
                        next = looking.heard(piece);
                    }
                    next
                }
                Err(why) => looking.heard(Err(why)),
            },
            Next::Run { number, what } => looking.ran(number, run(what)),
            Next::Over(ended) => return (ended, looking.text().to_owned()),
            _ => unreachable!("an answer ends with Piece::End or an error"),
        };
    }
}
```

What came of a call is an `Outcome` with the text for the model:

| `Outcome` | When | What follows |
| --- | --- | --- |
| `Good` | It was done. That nothing fits is a good result too. | The next call, or the next request |
| `Kept` | The same, and `Kept` has all rows of a `find` now. It names the sets that had to go for them. | The same. What found those sets can be asked again. |
| `Bad` | The model asked for something that there is not, such as a name it made up. | The same, and it counts as wrong. It is run again if the model asks again. |
| `Silent` | An app did not answer in time. | The same. The model may try it once more. |
| `Offered` | The person has to press something first. | The model may only answer |

- **Put each text of others in quotes, between the lines with the code.** `list` does so for the windows
  and `look` for what is in one. What your program says itself begins with `Sumi: `, and names things of
  others only in quotes.
- **`look` takes the `Snapshot` of a window** and gives the text for `Good`. Each table gets a name from your `Names`,
  and the same one when it is looked at again. It tells at most 20 rows, those in view, and at most 64 that are
  selected. A column has what its cells are worth, such as `"Total" (amount in EUR)`, `(number)` or `(text)`.
  Commands are not listed yet. If a window cannot be read, `why` makes the `Outcome` from the `ReadError`.
  None of these counts as wrong.
- **Keep `Tables` for a `find`.** Give `Tables::seen` each window that `look` gets. `Tables::query` turns a
  `FindRequest` into the `Query` for the app: it finds the columns by their titles and reads the amounts. What it
  cannot read it refuses with the sentence for `Bad`, and it guesses nothing: `1.310` in a column with 3 digits is
  refused, as it can be 1310 or 1.31. `Tables::found` makes the `Outcome` from the app's answer, and checks that it
  is one to this question. After `Refused::Changed`, read the window again and call `Tables::seen` before the next
  step: the column may count something else now.
- **Have one `Kept` for a conversation.** `Tables::found` puts rows there if the model asked for that, and those of groups
  always. The model gets a name such as `@rows1`, their number and the page, and not the rest. Give each `FindRequest`
  to `Kept::find` first: it answers those in kept rows, and gives `None` for the table of an app. At most 20,000 rows and
  1 MiB of memory are kept, and the oldest go first. One answer can have at most 100,000 cells, such as 7,142 rows with 14
  columns: with more, only its page comes. The model is told which rows went, and `Looking` lets it ask for them again.
  A `find` in kept rows takes up to 2.5 MiB more while it runs. Call `clear` when a new conversation begins, and `forget` for a
  set that no later question may have, such as when the person has taken its window out.
- **A `save` is only an offer.** `offer` makes the whole `.csv` file from kept rows and gives an `Offer` with its name, its
  bytes, its titles and its first rows, or the sentence for `Bad`. Show it with something to press, and give
  `Offer::told` to `Looking::ran`. The model can then only answer. After the person presses **Save…**, ask Sumi to
  save those exact bytes. Sumi waits for a second confirmation in its own box before writing the file.
  If the person dismisses the offer before pressing **Save…**, put `SAID_NO` on a line of its own before the
  very next question in that conversation. If the next question has no tools, discard the line.
  A failed save tells you too little to send that line. The model chooses the columns and suggests a name.
  Allow at most 48 ASCII characters before `.csv` and reject a leading dot. A file has at most 96 KiB. An amount is a plain number, and
  its title names the unit, as in `Total (EUR)`.
- **Between the cells of a `.csv` file is a `,`, and no cell is a formula.** A `'` stands before `=`, `+`, `-` and `@` at
  the start of a text, and after a `;`, a tab or a new line in it: a program with another region parts the file there,
  even within quotes. To such a program two whole numbers side by side can also be one, or a sum: it reads `-5,3`
  as -5.3 and can work `-5,-3` out as -8.3. Only numbers of the app can come together like that. A text behind them that
  could go on with it gets a `'` too.
- **Say which numbers the model worked out itself.** `unfounded` gives the numbers of an answer that stand in no
  result and in no words of the person, and are no sum, difference or share in percent of two that do. It is a help and
  no proof: a true number with a wrong name is not found, and with many numbers a wrong one can fit by chance.
  Give it all that the model was told, also the date, or "In 2026" gets a line.
  If delivery stops early, use `unfounded_in_part`. It leaves out a number that may still be growing at
  the end of the answer and checks the earlier amounts on the same line.

  It rather says nothing than something wrong. So these go unnoticed:
  - numbers up to 10, times and dates, and the place at the start of a line, such as `12. ` or `| 12 |`
  - numbers with a word such as million, or as `15k` or `15 m`, and `24 hours`, `12 months` or `365 days`
  - numbers in a word or name, and two with a `-` or `/` between them that can be a date, years or a telephone number
  - `265,000` for any number that rounds to it
  - many whole numbers up to some hundreds, as with many numbers told they are the sum, the difference or the share in
    percent of two of them
  - a missing minus sign, as a loss can be told in words

  `m` and `k` are units, and the number counts, if a result has a number with that unit.

  A number of more than 12 digits is only right if it stands there. "The other 4,999" of 5,000 gets a line, as a
  count that is wrong by one is what a model often gets wrong.
- **Give out names with `Names`.** `Names::begin` draws their letters. Draw again if `could_hold` says that
  a name with them can have the code in it, as `@kqz2` has `KQZ2`: it would not come to the model whole. `name` gives a thing its name, and
  `Names::target` tells what a name in a `Request` stands for. `None` means that the model made it up.
  `Target::window` is a window itself. `Reader` finds the same names in the answer.
- **Show `Looking::text`** and not the pieces. It never has a call that the model wrote as text, and it
  has passed `visible`. `…` stands for the code, but not if the model put visible signs between its letters, such as
  `K-7-Q-D`: that was shown before its end came. It is the answer only after `Ended::Answered` or `Ended::CutShort`.
  A quoted sign such as `‹tool_call>` can appear as `<tool_call>` in the displayed answer. A literal `‹`
  there looks the same. In a `find`, the same conversion applies to column titles and filter values.
- **Ask `has_call` when a question ends early**, by `Stop`, by an error or because the answer is cut short. If it says
  yes, `text` is only what the model said beside a call, such as "I save it now.", so do not keep it as the answer.
- **Ask `found_code` when the question is over.** If the model repeated the code, give `None` as the old code the next
  time. It also finds the code with signs between its letters, and in calls that could not be read. The model does not
  see it again in the later requests of this question. A call that holds the code is not run: the model hears that, and
  it counts as wrong.
- **What goes can differ from the text of your `Outcome`.** A window that was read after the code was drawn can hold
  it, and a long result is cut. So `Looking` puts `…` in the place of the code, but in the lines around a part. It
  stays if a quote, a new line, a sign that is written as `\u{…}` or more than four signs are between its letters.
  What went is in the `Conversation` of the next `Next::Ask`.
- **A quotation can look like a call.** `Looking` refuses a call if a tool result in this question contains a
  `‹tool_call>` passage with the tool name and the text and number values of its arguments. This can refuse
  an intended call too. Rewording can escape the check. Enforce access and consent separately.
- **Call `no_more_time`** when it takes too long for the person. The next request tells the model to answer. If the model
  calls once more all the same, that is not run, and one more request goes.

It always comes to an end:

| Limit | What happens |
| --- | --- |
| 8 requests | With the last one the model is told to answer. A call after that ends the question. |
| 4 calls in one answer | The others are not run. |
| 2 `find`s on one table in one answer | The others are not run. |
| The same call again, after it was done | It is not run, and the model is told. If a later answer has it once more, the question ends. |
| 3 wrong answers in a row | The question ends. An answer is wrong if no call in it was good and one was wrong. |
| A call as text, twice | The question ends. |
| 16 KiB for one result | It is cut at a line. A part from outside keeps its last line. |
| 4 KiB for the text beside calls | It is cut. |
| 64 KiB for results, calls and the text beside them, all together | The next request tells the model to answer, and at most one more goes after it. |

Every call gets a result, also one that was not run. `Ended::NotManaged` means that the model did not get
there. Say so to the person in your own words.

## See a window that does all this

Kokoro, the assistant (`user-std/kokoro`), is a whole program with a window that asks through `sumi-ai`. It
is **private to this repository**, and part of the desktop's boot image. Read it for how the rules above look in a
window. It is a library, so that host tests can press its keys, and a small `main.rs`:

| In the library | What it does | Tried by |
| --- | --- | --- |
| `Kokoro` | Decides what goes and compares after Enter. It has no window, thread or clock. Each call returns the `Act`s to do next | `src/tests/sending.rs`, `news.rs`, `talking.rs` |
| `Window` | Gives `Kokoro` what the person does, and keeps what is shown | `src/tests/window.rs` |
| `view` | Draws it. A press counts [only for what the person saw](../kami/clicks-and-keys.md#count-a-press-only-for-what-the-person-saw) | `src/tests/window.rs` |
| `Job` | Asks the service, on the second thread. `Job::run` is the only place that sends, with `To::Announced` | `src/tests/window.rs` |

`main.rs` connects them: `Window::job` gives the next job to
[`on_background`](../kami/background-work.md), and `Window::turn` counts the seconds in
[`on_tick`](../kami/background-work.md#count-the-seconds).

- **Between Enter and the first word the window says what it waits for.** `Doing::Waiting` is before the
  model has given any sign, `Doing::Thinking` after `Piece::Thinking`, and `Doing::Answering` once there
  is text.
- **`Kokoro::needs_consent()`** says whether the next Enter agrees to something in the notice, such as
  another model. The window then lets Enter count only after the notice was whole in view for half a
  second. It waits as long for a label that is new or says something else, and when something goes along
  behind the same labels that did not before, whatever the notice says.
- **It asks the desktop for the windows** with [Kami's `Reader`](../kami/reading-windows.md). Only the
  `Kokoro.app` in the boot image gets an answer. Any other copy gets `ReadError::Denied`, goes on, and
  says "Kokoro may not see windows."
- **It can ask a model only as part of the system.** The desktop gives `/svc/llm` to the `Kokoro.app` in
  the boot image. A copy that you install is an ordinary app and gets
  [none](#requirements).

What the window promises to the person is [AI6 in the
invariants](../../invariants.md#19-models-assistant-round-1). The documentation of the crate has an
example that runs. This runs the tests of Kokoro:

```sh
KOKORO_SEEDS=20 cargo test --manifest-path user-std/Cargo.toml -p kokoro
```

`KOKORO_SEEDS` is how many random sequences of presses are tried. Without it there are 200.

## Handle the errors

`Error` prints words that you can show to a person. `Failed` also has the reason if the
call to the service itself went wrong.

| Error | When | What to do |
| --- | --- | --- |
| `NoService` | `/svc/llm` is not in the view, or `llmd` is not running | Go on without a model. It is a normal state: login does not wait for `llmd`. |
| `NoModel` | You named none and there is no default | Let the person choose from `list`, or name the administrator |
| `UnknownModel` | No model has this name | The same |
| `PlaceChanged` | You asked with `To::Announced`, and the model has another place now, or another server or model stands behind the same words. It also comes after `llmd` was started again. No server got the question. | Get the list again, take the model from it, and show its place before you ask again, also if it reads the same |
| `Busy` | The user has two answers under way over all programs, or four are under way on the computer | Try again in a moment. An `Answer` that you hold counts. After a stop or a drop the next question is taken at once, unless all four places are taken. After several, `Busy` can come until the service is done with them. |
| `Stopped` | Your program called `stop()` | Keep the text that came |
| `Empty` | The conversation has no turn. Nothing was sent. | Add a turn with `user` first |
| `TooLong` | The conversation passes a limit. Nothing was sent. | `shorten` |
| `Failed(why)` | The server or the way to it failed. It can come after some text. | Show `why`, and keep the text that came |
| `Gone` | `llmd` ended in the middle | Ask again if the person wants to. The question may have been sent already. |

An error can come from `ask` and from every piece. A model that cannot be reached is an
error of the first piece, not of `ask`. `Error` and `Piece` can get new kinds, so each
`match` needs a last arm for the rest.

## Test your program

`Fake` answers from a script and records what it was asked:

```rust
use sumi_ai::fake::Fake;
use sumi_ai::{Conversation, Error, Models, Piece, Stop, To};

#[test]
fn it_asks_twice() {
    let models = Fake::new()
        .answers(vec![Ok(Piece::Text("Hello.".into())), Ok(Piece::End { cut_short: false })])
        .answers(vec![Err(Error::Busy)]);
    let mut conversation = Conversation::default();
    conversation.user("Say hello.");
    assert_eq!(models.ask(To::Default, &conversation, &Stop::new()).unwrap().count(), 2);
    assert_eq!(models.ask(To::Default, &conversation, &Stop::new()).unwrap_err(), Error::Busy);
    assert_eq!(models.asked().len(), 2);
}
```

| Function | What it does |
| --- | --- |
| `Fake::new()` | One model, `fake`, on this computer, which is the default |
| `with_models(…)` | Other models, for example one on another computer. Make them with `Model::new(name, place, default)`. The real service refuses such a model as `To::Announced`. |
| `with_unusable(…)`, `with_trouble(…)` | An entry that cannot be asked, and something that is wrong with the list |
| `with_tools()` | All its models can call tools. The calls come from your script, as `Piece::Call`. |
| `answers(…)` | The pieces of the next answer. If the first one is an error other than `Failed` and `Gone`, `ask` itself returns it. |
| `answers_then_waits(…)` | The same, and then nothing until the question is stopped. For a Stop button. |
| `list_fails(…)` | `list` gives this error |
| `asked()`, `asked_models()`, `asked_places()` | The conversations, the names and the announced places that were asked |
| `pieces_read()` | How many pieces were read, to see that your program shows each one as it comes |

Two things that the service does come only from your script. `Fake` has no limit on answers
under way, and it does not compare the model of `To::Announced` with its own. Use
`answers(vec![Err(Error::Busy)])` or `Err(Error::PlaceChanged)`. A script also answers for a
model that is not in its list. `UnknownModel` and `NoModel` come only when no script is left.

## Related

- [The README of `sumi-ai`](../../../frameworks/ai/README.md): its modules, its scope
  and why it is a framework
- [`ask`](../../../user-std/tools/src/ask.rs), a whole program that uses it
- [Creating a Sumi framework](../frameworks/creating-frameworks.md)
- [The /svc/llm protocol](../../reference/assistant/model-service-protocol.md)

The example and the tests run on a Mac. On 24 December 2026 programs used `Service` in Sumi, on
x86 and aarch64, with the code of `f0c657ee`: whole and broken answers, the
reasons in `unusable`, `PlaceChanged`, `Busy` for a third answer, and a `Stop` that ended a
real wait from another thread. `PlaceChanged` for another server behind the same place has run on the
host only. Kokoro's window asked `llmfake` in `kokoro-check` on x86 and aarch64, on 25 December 2026, and with a tool
on the 26th. That Kokoro opens and reads windows has run on
x86 and aarch64, on 25 December 2026. The program for `Stop` and `PlaceChanged` is
[`asktest`](../../../user-std/llmfake/src/bin/asktest.rs).
