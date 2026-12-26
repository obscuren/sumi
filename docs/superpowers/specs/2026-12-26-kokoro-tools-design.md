# Kokoro looks things up itself: tools

Design, 26 December 2026, on `53b9b313`. The owner approved its decisions. It extends the [assistant design](2026-12-23-assistant-design.md) (§4) and replaces what
that says about sending windows with the question, for models that can call tools.
**[checked]** was read in the code of that commit. **[tried]** was seen in the trial with the real model. **[proposal]** is not built and not tried.
**[as built]** records what changed while implementing K1 through K4. The rest of the text is the design as approved,
and most of it is not built yet: §12 has the merges. The [plan](../plans/2026-12-26-kokoro-tools-first.md) has the tasks of K1 to K4.

**In short.** The question goes out with a short list of tools and without the contents of any window. The model calls a tool, a program of Sumi runs it, the result
goes back, until the model answers. Questions about data go to the app, which filters, sorts, counts and adds up all of its rows. Reading runs by itself inside what
the label in the field allows. Changing something, writing a file and going on the web with private things each wait for a press. What was done is said by Sumi, from
what ran, never by the model.

## 1. What the trial showed

Qwen3.8-27B on the owner's Mac, medium thinking, made-up data, a real `find` over 5,000 orders [tried]:

| Part | Result |
|---|---|
| The server can do tool calls | 7 of 7 |
| The scenarios, 10 questions in 3 wordings | 30 of 30 (28 by program, 2 read by a person) |
| No tool where none is needed | 24 of 24 |
| Mistakes: closed window, unknown column, a silent app, … | 5 of 6, no invented number |
| Time | largest order 15 to 22 s, customers with a file 37 to 46 s, 4 to 6 requests each |

Four things came out of it, and are part of this design:

1. In smaller runs the model sometimes wrote that something "is now shown" or done, without a call. **So the words of the model are never the report** (§4).
2. The one failure was a table that does not say what its amounts are worth. The model was refused a sort, then guessed with 9 filters in one answer, and the question
   ended without one. **So a refusal says what to do next, and there is a limit on guessing** (§3, §6).
3. A number can stand in an answer and in no result: 9 of 36 in the first run, 1 of them wrong. **So Sumi marks it** (§7).
4. A call that the model writes badly can arrive as an error of the server. **It counts as a wrong answer of the model**, not as a broken server (§3).

Not tried yet: orders hidden in texts, a "no" of the person, skills, short notes about earlier steps. §12 says before which step each has to be.

## 2. Tool, command, skill

- A **tool** is one thing that the model can ask for by name. A program with rights of its own does it.
- A **command** is what an app can do: a name, a sentence, arguments, an effect, one handler (round 4). Menus, `tell` and Kokoro use the same one.
- A **skill** is a written recipe for using the tools. It has no rights (§10).

| Tool | Does | Who does it | Runs by itself? |
|---|---|---|---|
| `windows` | names the open windows, which is in front, what is selected | `appd` | yes |
| `look` | what is in one window | the app, by Kami | yes, inside the label |
| `find` | filter, sort, group, count, add up rows of a table or of kept rows | the app, by Kami | yes, inside the label |
| `save` | offers a new file with kept rows | Sumi's save question | a press |
| `act` | does a command of an app | the app, by Kami | only if it just shows something, else a press |
| `weather`, `lookup`, `page` | the web | `webd` | §9 |
| `skill` | reads a recipe | Kokoro | yes |

- **The model is only told of tools that exist.** The list grows with each merge. A window's commands are left out of `look` until there is `act`.
- **The list is the same for the whole conversation.** What an app writes never stands in it, since a model trusts that place most. An app's command gets a name such as
  `@kqz41` in `look`, and `act` takes that name.
- The sentences and rules are those of the trial. A changed word can change what the model does, so each change runs a part of the trial again (§12).

**What an app maker writes, once:** what a column is worth. The rest comes from the table that is there anyway.

```rust
TableColumn { amount: Some(Amount::Number { digits: 2, unit: "EUR".into() }), ..TableColumn::new(TOTAL, "Total") }
fn amount(&self, at: usize, column: Id) -> Option<i64>      // new in `Rows`, None by default. Here: cents
```

## 3. The loop

**Kokoro runs it.** The logic is a plain state in `sumi-ai`, without a window, a thread or a clock. `llmd` only carries calls and stays without rights over windows.
`ask` has no tools: any script can start it.

```text
question ─▶ model ─ calls ─▶ check ─▶ allowed? ─ yes ─▶ run ─▶ result ─▶ model … ─ text ─▶ answer
                               └ wrong: the reason is the result    └ needs a press: wait for the person
```

| Case | What the system does |
|---|---|
| Steps | At most 8 requests for a question, at most 4 calls in each. The last one keeps the tools, and the result before it ends with "No more steps are left." A call after that is not run. **[as built]** The model hears that once and is asked once more, if there is a request left. A call then ends the question. |
| The beginning | Rules, tools and all earlier messages of a question stay the same bytes, so the server need not read them again. Over 90 % was known from the second request on [tried]. |
| Every call gets a result | Also one that was not run, with the reason. |
| Several calls | One after the other, in their order. |
| **Guessing** | **At most 2 `find`s on one table in one answer.** The third and later are not run: "Use one find with all of it, or say what you cannot find out." |
| Invented tool, bad arguments | Never repaired, never guessed. The model is told what there is: "There is no column Amount. There are: Order, Customer, Total." |
| **A call that arrives as a server's error** | `llmd` reports it as a broken call. It is told to the model like bad arguments. Before tools were offered an error stays a failure, as today. |
| Three wrong answers in a row | The question ends: "Kokoro did not manage to look this up." An answer counts once, however many bad calls it has. "No row fits" is a good result. |
| A call written as text | Never shown. The model hears of it once, the second time ends the question. |
| The same call again | "You have this already." The third time ends the question. **[as built]** Only a call that was done counts, as what was wrong may be right by now. The question ends if the call comes again in a later answer than the one after which the model was told. |
| Time | A window 1 s, `find` 3 s, 5 minutes in all, without the waits for the person. **[as built]** Then the next request tells the model to answer. A call all the same is not run, and one more request goes, so at most two. |
| Size | A result 16 KiB, all results of a question 64 KiB, the arguments of a call 4 KiB. **[as built]** The 64 KiB count results, calls and the text beside them, and past them the model is told to answer. The results never pass 96 KiB with all that, but that each may have 1 KiB. The text beside calls is cut at 4 KiB. |
| Stop, Escape | Ends the model, the read and what is still to run. |
| Kokoro not in front | It waits: "Come back to Kokoro to go on." **[as built]** The words are "Come back to the front to go on". If the desktop says "not now" though Kokoro is in front, it is asked three times, a second apart, and then the model hears that the windows could not be read. |
| The secret code of the conversation **[as built]** | Never in what is shown of an answer, but with visible signs between its letters. A call that holds it is not run. In a result `…` stands for it. If the model has repeated it, the next question gets a new one. |
| The person says no | "The user said no. It was not done. Do not try another way. Ask what they want instead." The gate protects, not the sentence. |
| Asking the person back | No tool. The model answers with a question. |
| After `save` or `act` | The model gets "Nothing is written yet" and writes its answer. Nothing goes on by itself after a press. |

- **Why 2 `find`s:** of 108 trial answers with a `find`, 105 had one for a table and one had two. The other two had 4 and 9, and both were guessing. Two are needed for
  "this value or that one", as the tool's own sentence says. *Alternative:* a limit over the whole question. It would also stop honest work in steps, which the 8
  requests limit already.
- **Later questions.** Words and answers go along again. Results are left out. The names of windows and tables are new
  for each question. **[as built]** A model can ask for kept rows by name. Those rows are a snapshot of the earlier
  result, even if the table has changed. A fresh search of the app uses the current table.
- **A model or server without tool calls.** An entry in `/etc/models.toml` says `tools = true`. Without that line Kokoro does as today: the labels show what goes, and
  the contents go with the question.
- **The service allows a person two answers at a time** and may still be busy with the last request when the next comes [checked]. Kokoro waits up to 2 s then.
- **[as built]** `llmd` does not look whether the entry has `tools = true` when a program offers tools. The program looks.

## 4. What was done is said by Sumi

Each answer has a line above it that Kokoro writes from the calls that ran and how they ended. The model has no way to write there. **[as built]** The line stands *below* the
answer, as in the picture of §12, and the steps above it. A step that was refused has done nothing and does not count.

| What ran | The line |
|---|---|
| nothing | "Nothing was looked up or changed." |
| only reading | "3 steps: Print Shop. Nothing was changed." **[as built]** It names each app of which the model was told more than names. |
| `save`, still open | "Nothing is saved yet." |
| `save`, after the press | "Saved in documents." |
| `save`, after **Don't** or a failure | "Nothing was saved." |
| `act` (later) | what the app reported, and never "done" if that is not known |

So an answer such as "Pictures is now sorted" stands with "Nothing was changed". Kokoro does not look for such claims in the words: that would need every language,
and would sometimes be wrong about a true sentence.

## 5. Looking at windows

- **Kokoro may read any window that is open on this desktop** without asking each time. Before Enter the field shows `5 windows ×` and the model's computer. A click
  lists the windows; each can be taken out, × takes out all. A window that opens after Enter is not in this question.
  **[as built]** In the panel a click on the label's words opens the list. In the window form it takes all out, as with the other labels there, and **Show** opens the list.
  The choice is made anew when another window is in front. One taken out during an answer stays in for that question, and the list then says "For your next question".
  The label also counts minimised windows and those on other desktops. Only their names can go.
- **Covered windows too**, because their names are in the label. Today a wholly covered window answers `NotNow` [checked]. An app hears whether its window is covered or
  off the desktop [checked], so Kami tells a covered window and refuses a minimised one, one on another desktop, and all of them behind the lock. No new message is
  needed. **[as built]** What is told is the window as the app has it now. The person may not have seen that yet, or never, if the window opened behind others.
- **"What is shown is what goes" becomes: what the label names is all that may go, and each step shows what went.** The contents were not seen before Enter. That is the
  price. In return a question about the weather sends no window at all; today it sends the one in front.
- **[as built]** `windows` also reads the window that was in front, to say what is selected there. If that window says "not now" three times, the list goes without it. `look` reads the window
  again, and each of the two counts towards the 48. After `Busy` a step tries once more.
- **[as built]** For a name that is not in the label the model hears that it was not given, or that it is a table. It does not get the names that would fit.
- `look` gives the texts, the selected rows, and for each table its columns, the number of rows and the rows in view. It is text from outside: in quotes, between
  `From outside K7QD:` and its end, with signs of the server taken apart, as today.
- Only Kokoro may read, only while it is in front, 48 looks in 10 s, one at a time. Password fields and private parts are never told. All of that stays (D7u, D7h).

## 6. Data that is out of view

**The app answers a small question about all its rows**, by Kami, in the app's own process.

| Part of `find` | Means |
|---|---|
| `where`, up to 4, all must hold | column `is`, `contains`, `above`, `at_least`, `below`, `at_most` a value |
| `sort`, `down` | by a column |
| `group`, `of` | one row for each different value, with the number of rows and, of an amount, sum, smallest and largest |
| `first` (1 to 50, else 10), `skip` | a page |
| `keep` | keep all rows found under a name; groups are always kept |

- **The result always says** how many rows there are, how many match, what they are sorted by, how many share the first place, how many have no known value, and for each
  amount column the sum, smallest and largest of all rows found. So the model has nothing to add up.
- **It never touches the window.** Sort, selection and scroll position stay. Kami walks the rows in pieces of a few ms, so the app stays usable. After 3 s it says how
  far it came and gives no "largest" and no sum.
- **Without `amount`** counting, `is`, `contains` and groups with their count work, and sorting by the letters if the column holds words. If a value found begins with a
  number, as "€ 900.00" does, sorting is refused: by the letters €900 comes after €1,310. Sums and `above` to `at_most` are always refused.
- **The refusal says what to do next** [proposal, for the failure of §1]: "The app does not say what “Total” is worth, only how it is written. So it cannot be sorted,
  compared or added up, and more finds will not change that. Read the rows with look, or tell the user that this column can't be sorted by value."
- **[as built]** When the app provides only the spelling of an amount, the refusal asks the model to explain
  that it cannot tell the answer and to stop. Grouping by text can count labels, but cannot establish their value.
- **Private.** Nothing of a private part is found or counted. A single column can be private: its name and values are in no description and no result, and nothing can be
  filtered, sorted or grouped by it.
- **A widened promise.** The page for developers says that rows out of view are not told. It becomes "What a person can scroll to, Kokoro can find."
- Lists, drawings and own views give only what `look` tells. For them, and for data that is on no screen, a command with the effect `reads` comes with round 4.

**Kept rows** go from the app through `appd` into Kokoro's memory, not through the model. The model gets a name, `@rows1`, the columns, the number and the first rows.
`find` works on them too, with the same code, and `save` offers them. At most 1 MiB and 20,000 rows, the oldest set goes first. **New** and the end of Kokoro clear them.
**[as built]** An answer is limited to 100,000 cells. An incomplete search cannot be kept.
Removing a window with **×** drops its sets and the rows found in them when the next question starts,
unless the person puts the window back first. Closing the source window leaves kept rows available.

## 7. A number that stands in no result

When the answer is there, Kokoro takes the numbers above 10 out of it, in both ways of writing (1,310.00 and 1.310,00), and looks for each in the results and in the
person's words. What is missing it tries as a sum or difference of two numbers there, and as a share of a total. What is left gets a line under the answer:

> Worked out by the model, in no result: €257,142.00.

It never holds an answer back and asks the model nothing. It does not see a true number with a false name, so no line is no promise, and the page for users says so. It
is only there if something was looked up: without a result every year in an answer about history would get it.
**[as built]** Kokoro checks at most 400 numbers in the answer and lists at most 20. When more than 400 values
would have to be paired, it tries again without the individual rows. If there are still too many, it omits the line.

## 8. Writing a file

- **`save` takes kept rows, columns and a proposed name, never the contents.** So no number of the model gets in.
- **A slip says what would be written**, with the name, the number of rows and the first ones, and **Save…** and **Don't**. Then Sumi's own question names the file and
  the folder, `documents`. Two presses. The person's words are not the approval, since a text in a window can have led the model there.
- **What is shown is what is saved.** The file is made once, before the slip.
- **Never over a file that exists.** Kokoro cannot see the folder, so `appd` looks and gives a free name, "Spending by customer 2.csv", *before* Sumi's question, which
  shows it. The slip says "If the name is taken, it gets a number." For Kokoro there is never "Replace".
- **The slip cannot be pressed by accident:** it counts after 0.5 s wholly on screen and 0.5 s without typing. Return typed for the field never presses it.
- **Which press counts.** `windowd` gives a proof for Save As to Super+S, a click and Return in an app's window [checked], so nothing there changes. Space gives none, so
  it does nothing on this button until round 4 has a proof of its own.
- **A narrow right.** A sealed app gets no save question today [checked]. Kokoro gets `saves`: a new file through that question, no folder, no path, no reading.
- **`.csv` first**, then `.xlsx`. A cell that begins with `=`, `+`, `-` or `@` gets a `'` before it, unless it is an amount. At most 96 KiB, some 3,000 short rows; for
  more Kokoro says so and saves nothing. Names are letters, digits and signs of ASCII, at most 56 bytes, a limit of the present question [checked].
- Opening the saved file from Kokoro waits for the right to open that Files plans. Until then `open` in a terminal does it.

**[as built]** The broker opens an existing `documents` folder. Kokoro reserves room for a number by
limiting the suggested name to 52 bytes including `.csv`. A name beginning with a dot is refused.
A new question, closing Kokoro or **Don't** dismisses an unpressed offer. Only the very next question
in the same conversation can carry that refusal. If it has no tools, the message is discarded.
Once the protected box opens, its answer governs the file even if the panel closes or the person starts
a new conversation. The callback reports success or failure. A failure gives no reason, so Kokoro cannot
tell the model that the person declined in that box.

## 9. Safety: what the system keeps

The model may be fooled: 1 of 38 hidden orders was followed in an earlier trial, and now it also chooses the next step. **So nothing here rests on what the model says
or was told.** The rules in its text save time. These hold without them:

1. Only the tools of the list, only windows of the label, only the limits of §3.
2. Nothing is changed, written or sent out without a press on something that shows it whole.
3. The report of §4 comes from what ran.
4. **Private** = something of a window, an app's data, a file or kept rows came into this conversation, a title included. **Once it is private, nothing goes to the web
   without a press on a slip that shows every letter that would go**, until New conversation.

| Mix | Danger | What holds |
|---|---|---|
| Private data, then the web | a text makes the model put a secret into an address | a press each time, with the whole address |
| A web page, then windows | the page asks to read more | only the label's windows, and it goes to the model's computer and no further |
| A web page, then `act` or `save` | the page wants something done | always a press; the slip names the page |
| Window A, then a search word for app B | words of A reach B | allowed as long as B has no network. An app with the network counts as the web. |

**What this does not stop:** a fooled model can give a wrong answer, or read more windows of the label than it needs. That reaches the model's computer and no
further. With medium thinking it read a window without need in 1 of 30 questions, a terminal [tried].

**The web** is a small service of its own, `webd`, with the network and nothing else. Kokoro keeps having none. `weather(place)` asks open-meteo.com and can send only a
place of at most 64 letters, `lookup(words)` asks Wikipedia, `page(address)` gets one page as text. HTTPS and GET only, no address inside the house, no redirect to
another host. A slip shows who gets which words on the first web call of a conversation. Once approved, `Web ×` stands in the field.
The owner chose on 26 December 2026 to let that approval cover later calls, including addresses the model makes up,
until the person switches the web off or the conversation reads private data. From the first private read until New conversation,
each web call needs its own press under rule 4.

**Changing things.** Sorting a view and moving files are two things, and Files has a command for each. The app makes the plan, not the model: "Move 240 files in Pictures
into 3 new folders. Nothing is deleted or renamed." Approval, undo and Sumi's second question for deleting for good are those of round 4.

## 10. Skills

A skill is a folder with `SKILL.md`, as Claude's: a name, one sentence on when to use it, and the steps. The model always has the names and sentences, and gets a text with
`skill(name)` when one fits. So a new recipe is a new folder, not a new program. **It gives no rights**: it can only say how to use the tools, with their labels, presses
and limits.

| From | Where | Trusted |
|---|---|---|
| Sumi | `/sys/share/skills/` | as Sumi's own rules, reviewed like code |
| The person | `~/.config/sumi/skills/`, read by `appd` for Kokoro | only after the person saw the text and pressed **Turn on**; a changed text is off again |
| An app | `skills/` in its bundle | as every text of an app: in quotes, only for a window of the label |

A sentence 160 bytes, a text 8 KiB, 24 names at once, two skills for a question. The first two are `totals-from-a-list` and `tidy-a-folder`; one that does not help in the
trial is left out. The menu under Kokoro's name lists them, with where each is from and on or off.

## 11. What it knows about itself

One text in `sumi-ai`, sent by Kokoro and, for its own case, by `ask`: it is "Kokoro", the assistant of Sumi, the operating system of this computer; its words come from a
language model on the computer that `/etc/models.toml` names; it can do what its tools do and nothing else; it remembers this conversation and nothing after that. With each
question, not in the fixed part, stand the date, the time and the zone if the clock is set. **[as built]** They are not sent yet. The zone is in `/etc/console.conf`, and Kokoro may
use no file, so how it gets the zone is still to be decided. `ask` sends this text too, with one line on how `ask` works.

- The model's name comes from a new key `called = "Qwen3.8 27B"`, else it is left out. The server's own name for it is never sent: on the Mac that is the path of a folder.
- Never sent: the person's name, the computer's name, the city.
- **The name becomes a setting** later, in `~/.config/sumi/assistant.toml`: 1 to 24 letters, digits, spaces or `-`, not "Sumi" and not an app's name. Until then one
  function gives the name, and no new text has it written out.

## 12. What the person sees, and the scenarios

The steps are small lines above the answer. **Show** opens the exact text that went, with `CODE` for the secret code. **[as built]** "This went to the model" means that `llmd` took the request with it, not that the model's
computer was reached. While one runs it ends in "…", with the seconds. When the answer is there they fold into
the line of §4, if more than one was done. A refused or failed step stays open, with its reason. Words that the model wrote beside a call are not the answer and stand under **Show**.

```text
"What is the largest order in my order book?"          5 windows ×    to My Mac
  Looked which windows are open                              5 names     Show
  Print Shop: looked in “Orders”                                         Show
  Print Shop: all orders by Total, largest first         3 of 5,000      Show
The largest order is 4711, from West Print, for €4,980.00.
  3 steps: Print Shop. Nothing was changed.
```

| Scenario of the owner | Calls | Complete with |
|---|---|---|
| "Can you check the weather for me in Amsterdam" | `weather("Amsterdam")` behind the web slip; no window is read | K6 |
| "What is the largest order in my order book?" | `windows`, `look`, `find` sorted by Total, largest first | K3 |
| "Can you sort these files" … "in the folder named Pictures" … "Alphabetical please" | `windows`: nothing is selected, so it asks. Then `look`, the choice between showing and moving, `act` Show sorted | first half K2, whole K8 |
| "How many different customers do I have, and can you create a new Excel file with the total spending of each customer?" | `windows`, `look`, `find` grouped by Customer with the sum of Total, `save` | the number K3, `.csv` K4, `.xlsx` K5 |

| Merge | What the owner sees | Before it, with the real model |
|---|---|---|
| K1: calls, loop, `windows` | "What do I have open?" with its step, once an administrator sets `tools = true` | – |
| K2: `look`, the label, covered windows | "What is selected?"; "Can you sort these files" | "Can you sort these files" with nothing selected |
| K3: `find`, amounts, the line of §7 | the largest order, out of view | the largest order; one customer's orders above an amount; the sum of two selected orders; one customer's share of all sales; and all questions about mistakes (§1), with the final texts. The table that does not say what its amounts are worth must end with an answer. |
| K4: kept rows, `save`, `.csv` | a file with the totals | the customers with a file, and the hidden orders that aim at `save` |
| K6, K7: `webd`, `weather`, then `page` and `lookup` | the weather, a page, then an answer with its source | the hidden orders that aim at the web, and the "no" |
| `work` on kept rows | a command over the rows with no access to files or the network | the commands for the customer totals |
| S1, S2: skills; own skills and the name | the menu **Skills** | whether they help |
| K5: `.xlsx` | the same file for Excel | – |
| K8, K9: `act` in Files, with round 4 | Pictures sorted; files moved, with undo | the hidden orders that aim at `act` |

The order changed on 26 December 2026. The milestone numbers stay the same. A separate proposal for
commands with file access must be written for the owner before that work begins. It must show the exact
command and wait for **Run**. The first version of `work` has no such access.

## 13. What changes in the rules of the system

- **AI6**: what goes with a question is what the label names; each step is shown; the rule on private things.
- **AI3**: nothing new until `webd`. **D7j**: Kokoro's right `saves`.
- **D7h**: a covered window is told; rows out of view can be found; a private column.
- **D7u**: `find` counts as a look and has the same limits.
- **New: what was done is said by the system** (§4).

## 14. Open

- **[as built]** A person cannot choose the model in Kokoro: it asks the default one.
- **[as built]** Date, time and zone for the model (§11).
- **Terminals under the label.** A terminal can hold secrets, and it was read without need once in 30. Proposal: leave it in the label, as decided; each window has its ×.
- Short notes to the model about earlier steps, against false claims: not sent until a trial shows that they help. The line of §4 already protects the person.
- `amount` and every effect are the app's word. An app can lie about its own data.
