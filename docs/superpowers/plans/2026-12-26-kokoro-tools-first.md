# Kokoro's tools, first merges (K1 to K4): implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Kokoro's model calls tools to list windows, look into them, search all rows of a table and offer a `.csv`, instead of getting windows as text.

**Architecture:** `sumi-ai` holds the loop as a plain state; Kokoro runs what it asks for; `llmd` only carries tools, calls and results. A question about rows goes Kokoro, `appd`, Kami, and Kami answers it in the app's process with one engine that Kokoro also uses on kept rows.

**Tech stack:** Rust, `sumi-proto`, `sumi-exchange`, Kami; `serde_json` as in `llmd`, now also in `sumi-ai`.

**Status:** K1 (Tasks 1 to 6) is built and tested on the host, and in `kokoro-check` and `fude-net` in a guest (26 December 2026). K2 (Tasks 7 to 9) is built and tested on the host, and in `kokoro-check` in a guest (26 December 2026). K3 (Tasks 10 to 14) adds table search. Step 8 of `kokoro-check` passed on x86 and ARM in the first guest trials (26 December 2026). K4 (Tasks 15 to 18) adds CSV offers and step 9. See the [test record](../../engineering/assistant/model-checks.md#observations) for results. The boxes are not kept up to date. Where the code decided something else, the spec says **[as built]**, and the code counts before the sketches of types below.

**Spec:** [Kokoro looks things up itself](../specs/2026-12-26-kokoro-tools-design.md) (§ below is its section). Planned against `53b9b313`; line numbers move, names count.

## What does not work with the present code, and the answer

| # | In the code | Answer |
|---|---|---|
| 1 | Kami refuses a covered window (`describing.rs`, `part`: `target.shown.visible`). | No new message. `Activity.main_visibility` already tells `OBSCURED` from `OFF_DESK`; behind the lock it is `OFF_DESK`. Kami tells the first and refuses the second (Task 7). |
| 2 | A sealed app gets no save question: `picker_subject` wants `profile.document`, `access.live` and `access.entries`, and drops the request without a word. | A right `saves` in `Rights`, a path for sealed apps, and "new file only" (Task 16). |
| 3 | Kami sends a copy to save only for Super+S. | `windowd` already takes the proof of a click or Return for Save As (`Keyboard::exchange`, `chooser`). Kami gets a request that waits for that proof, like `views.rs` (Task 15). Space gives no proof, so it does nothing there. |
| 4 | `SaveAs` asks "Replace?" for a taken name, and Kokoro cannot see the folder. | `appd` picks "NAME 2.csv" before Sumi's question (Task 16). The slip says that this can happen; the step says "Saved in documents" without the name. |
| 5 | An old `llmd` refuses roles and pieces that it does not know; the list of models has no room for a flag. | New requests at 0x1a04 to 0x1a07, and a piece that only a client gets that offered tools (Task 1). |
| 6 | A person has two answers at a time, and the service can still be busy with the last one. | Kokoro tries again for 2 s when a later request of the same question gets `Busy` (Task 5). |
| 7 | A sealed app does not hear of the lock, only that it is off the desktop. | Kept rows are cleared by New and the end of Kokoro. They stay in its memory behind the lock, like its conversation. |

## Global constraints

- For every builder: own copy by `git archive`, tests first and seen to fail, break your own code once, never `cargo test --workspace`, never `cargo fmt` (`rustfmt --check`), no commit by a builder.
- No new crate for Sumi. `serde_json = { version = "1", default-features = false, features = ["std"] }` is new for `frameworks/ai` only (as in `llmd`).
- **Numbers:** `llm.rs` 0x1a04 to 0x1a07 and `Piece` kinds 4 and 5; exchange tags **70 to 74** (75 stays free; 53 to 69 belong to rounds 3 and 4); description record **130** (129 is round 4's).
- **Limits:** 8 requests, 4 calls in one answer, 2 `find`s on one table in one answer, 3 wrong answers in a row, arguments 4 KiB, a result 16 KiB, results 64 KiB for a question, a window 1 s, `find` 3 s, 5 minutes. Kept: 1 MiB, 20,000 rows. A file 96 KiB. If a limit changes, `git grep` its number in all tests.
- **The tried words.** The descriptions of the tools are those of `frameworks/ai/src/tools/tried.json`. The rules and the sentences in the middle of a question are those of `tried-words.json` beside it (`rules`, `last`, `over`, `as_text`, `no`, `saving`). Byte for byte, but for lines and arguments of tools that are not there yet. A changed word goes to the coordinator, who runs the part of the trial named in the spec, §12.
- No question, answer, title, row, call or result in any log or `Debug`. `llmd` never logs a server's text.
- Without `tools = true` for the model, everything is as before, byte for byte.
- Texts for the person never have "Kokoro" written out in new code: `sumi_ai::NAME`.
- Every task: affected pages by `AGENTS.md`, "Assess documentation impact". Commits that land on `main` are Full tier; the tier in the tasks is for the step before.

## Order, and who can work at the same time

| Merge | Tasks | He sees |
|---|---|---|
| **K1** | 1 protocol, 2 `llmd`, 3 calls and tools in `sumi-ai`, 4 the loop, 5 Kokoro, 6 guest and pages | "What do I have open?" with its step, once `tools = true` is set by hand |
| **K2** | 7 covered windows, 8 `look`, 9 Kokoro, guest, on by default | "What is selected?", "Can you sort these files" |
| **K3** | 10 `find`: types and engine, 11 amounts and Kami, 12 `appd`, 13 `sumi-ai`: `find` and the numbers, 14 Kokoro, Print Shop, guest | the largest order, out of view |
| **K4** | 15 Kami: save by a press, 16 `appd`: a new file only, 17 `sumi-ai`: kept rows and `.csv`, 18 Kokoro: the slip, guest | a file with the totals |

K1 leaves the key off in our own images, because with names only it could answer less than today. K2 turns it on.

After K4 the agreed order is weather, reading a page, lookup, a command confined to kept rows, skills,
then Excel files. The [design](../specs/2026-12-26-kokoro-tools-design.md) keeps the original numbers in §12.
Commands with file access require a separate written proposal for the owner before implementation.

| Builder | Tasks, in order | Files that only this builder touches |
|---|---|---|
| A | 1, 2, then 12, 16 | `crates/sumi-proto/src/llm.rs`, `user-std/{llmd,llmfake}`, `user-std/appd` |
| B | 3, 4, 8, 13, 17 | `frameworks/ai` |
| C | 7, 10, 11, 15 | `user-std/{kami,sumi-ui,sumi-exchange}`, `apps/Shop`, `user-std/suzuri` |
| D | 5, 6, 9, 14, 18 | `user-std/kokoro`, `user-std/tools/src/ask.rs`, `xtask`, `user/testconf` |

- **At once, from the start:** 1, 3 (against the types of Task 1 below), 7 and 10. Then 2, 4 and 11 side by side. D begins with 5 after 4; its earlier work is the views with made-up steps.
- 15 and 16 need nothing of K3 and can be built beside it. 12 needs 10. 13 needs 10. 17 needs 13.
- Shared files: `docs/invariants.md` and the pages. Builders write their text into their report; the coordinator puts it in at the merge.
- Not beside this: round 3 tasks 9a to 11 and round 4 task 4b (Kami's `runtime.rs`, Kokoro's views).

## Review focus

1. **The next request comes while the service still ends the last one.** The person expects the question to go on. Test `a_busy_service_is_asked_again` (Task 5).
2. **The person switches to another window in the middle.** It waits and goes on, and loses nothing. Test `a_look_waits_until_kokoro_is_in_front` (Task 5).
3. **An app changes its table while it is searched, or closes.** No mix of old and new rows. Tests `a_changed_table_does_not_mix` (Task 11), `an_app_that_ends_is_gone` (Task 12).
4. **A model says "saved" and nothing was.** Test `the_line_of_what_was_done_does_not_come_from_the_answer` (Task 5), and again with a slip in Task 18.
5. **A name or cell from an app looks like an order, a formula or a tool's name.** Tests `a_title_cannot_end_its_part` (Task 4), `a_formula_becomes_text` (Task 17).

---

# K1: calls, the loop, `windows`

### Task 1: tools in the protocol

**Tier:** Full. **Files:** `crates/sumi-proto/src/llm.rs`; `docs/contributing/assistant/changing-the-protocol.md`.

**Produces:**
```rust
pub const TOOL: u32 = 0x1a04;   pub const CALLED: u32 = 0x1a05;
pub const RESULT: u32 = 0x1a06; pub const DETAILS: u32 = 0x1a07;
pub const TOOLS_MAX: usize = 16; pub const TOOL_NAME_MAX: usize = 32; pub const TOOL_TEXT_MAX: usize = 1024;
pub const SCHEMA_MAX: usize = 8 * 1024; pub const CALLS_MAX: usize = 16; pub const ARGUMENTS_MAX: usize = 4096;
pub struct Tool { pub name: String, pub text: String, pub schema: String }       // request, reply is bare OK
pub struct Call { pub number: u16, pub name: String, pub arguments: String }
pub struct Called(pub Call);                                                     // request: belongs to the assistant turn before it
pub struct CallResult { pub number: u16, pub more: bool, pub text: String }      // request, text at most TURN_TEXT_MAX
pub struct Details { pub name: String, pub tools: bool, pub called: Option<String> }
pub struct ModelDetails(pub Vec<Details>);                                       // reply to the empty request ListDetails = DETAILS
enum Piece { .., Call(Call) /* 4 */, BrokenCall /* 5 */ }
```
- `Tool` comes before the first `Turn`. All `Called` of a turn come right after it, and before the first `CallResult`. Tool texts, calls and results count in `QUESTION_MAX`.
- `number` is given by `llmd`, from 1, and counts through one answer. The client gives the calls of the whole question numbers of its own when it sends them back; the server only needs them to be equal in both places.
- `Piece::Call` and `BrokenCall` go only to a client that sent a `Tool`.
- A name is 1 to 32 bytes of `[a-zA-Z0-9_-]`; `Call::name` may be any text up to 32 bytes, as the model can invent one. Longer is `BrokenCall`.

- [ ] **Step 1: failing tests** in the module's `tests`, in its own pattern (`check`, pinned layout, fuzz): `tools_calls_and_results_round_trip`; `the_numbers_are_pinned`: `assert_eq!([TOOL, CALLED, RESULT, DETAILS], [0x1a04, 0x1a05, 0x1a06, 0x1a07])` and kinds 4 and 5; `the_largest_tool_fits_a_message`; `a_tool_name_with_a_space_is_refused` → `BAD_MESSAGE`; `random_bytes_never_panic` for each new decoder; `older_pieces_keep_their_bytes`.
- [ ] **Step 2:** `cargo test -p sumi-proto llm` fails to compile.
- [ ] **Step 3:** implement with `Body` and `codec!`. Correct the table of ordinals at the top of the file and the sentence that a new kind needs a new request.
- [ ] **Step 4:** the same command passes. **Step 5:** commit `sumi-proto: tools, calls and results for a model`.

### Task 2: `llmd` carries them

**Tier:** Full. **Needs:** 1. **Files:** `user-std/llmd/src/{questions,chat,worker,models}.rs`, `user-std/llmfake/src/lib.rs`, `user-std/llmfake/tests/llmd.rs`, `docs/internals/assistant/llmd.md`, `docs/administration/assistant/setting-up-models.md`.

**Produces:**
```rust
pub struct Asked { pub tools: Vec<Tool>, pub entries: Vec<Entry> }                       // replaces `turns` in Work
pub enum Entry { Said(Role, String), Calls(Vec<Call>), Result(u16, String) }             // Calls joins the assistant's Said before it
pub fn request(model: &str, settings: &Settings, asked: &Asked) -> Vec<u8>
impl<F> Reader<F> { pub fn new(tools: bool, output: F) -> Self }
// /etc/models.toml: `tools = true`, `called = "Qwen3.8 27B"` (1 to 64 letters that can be seen)
```
**Decisions**
- JSON: `"tools":[{"type":"function","function":{"name","description","parameters"}}]` after `messages`, `parameters` as the parsed schema; a schema that is no JSON object ends the question with `INVALID`. A call goes as `"id":"c3"`, its result as `"role":"tool","tool_call_id":"c3"`. An assistant turn with calls has its text as `content`, `""` if none.
- Fragments of `delta.tool_calls` are put together by `index`: at most 16 calls, a name of 32 bytes, arguments of 4 KiB. **Past a limit, without a name, or if the stream ends in the middle: `BrokenCall`, then `End`.** `llmd` does not check the arguments.
- **With tools, an `error` event inside a stream that began with 200 gives `BrokenCall` and `End { cut_short: false }`, whatever it says.** Its text is neither read nor logged. A status other than 2xx, a lost connection and silence stay `Failed`. *Why not by its words:* they are one server's. If the server is really broken, the loop ends after three.
- Calls are given when the answer ends, in the order of `index`, after all text.
- `llmfake`, by the first words of the question if tools are offered: `call windows`; `call look WORD` and `call find WORD` (it takes the first `@name` in a line with WORD from the results); `call wrong` (a tool `nothing`); `call broken` (half a call, then an `error` event); `call again` (the same call for ever); `call many` (5 calls). When the last message is a result it answers `Got: ` and the first line of that result, but for `call again`. Its log says only how many tools and results came.

- [ ] **Step 1: failing tests.** `chat.rs`: `without_tools_the_request_is_the_same_bytes` (against the present golden string), `tools_calls_and_results_as_a_server_wants_them`, `fragments_become_one_call` (name in one event, arguments in three, two indexes mixed), `an_error_in_the_stream_with_tools_is_a_broken_call`, `the_same_error_without_tools_is_a_failure`, `a_call_that_is_too_long_is_broken`. `questions.rs`: `a_result_without_its_call_is_refused`, `tools_count_in_the_length`, `a_client_without_tools_gets_no_call`. `models.rs`: `tools_and_called_are_read`, `tools_with_a_word_refuses_only_that_entry`. `llmfake/tests/llmd.rs`: `a_call_and_its_result_go_round`.
- [ ] **Step 2:** `cargo test --manifest-path user-std/Cargo.toml -p llmd` and `-p llmfake` fail.
- [ ] **Step 3:** implement. **Step 4:** both pass. **Step 5:** commit `llmd: a model can call tools`.

### Task 3: calls and the table of tools in `sumi-ai`

**Tier:** Full (what goes to a model). **Needs:** the types of 1. **Files:** create `frameworks/ai/src/{tools,itself}.rs`, `frameworks/ai/src/tools/tried.json`, `frameworks/ai/examples/tools.rs`; modify `conversation.rs`, `service.rs`, `fake.rs`, `lib.rs`, `Cargo.toml`, `CHANGELOG.md`; `docs/developers/assistant/using-sumi-ai.md`.

**Produces:**
```rust
impl Conversation {
    pub fn offer(&mut self, tools: Tools);
    pub fn calls(&mut self, text: &str, calls: Vec<Call>);      // Call { number: u16, name, arguments } of sumi-proto
    pub fn result(&mut self, number: u16, text: &str);          // signs of a server taken apart, as in `user`
    pub fn entries(&self) -> impl Iterator<Item = Entry<'_>>;   // Said, Calls, Result. `turns` stays for who has no tools
}
pub enum Piece { .., Call(Call), BrokenCall }
impl Model { pub fn tools(&self) -> bool; pub fn called(&self) -> Option<&str> }
#[derive(Clone, Copy)] pub struct Tools(u16);                   // a set. Tools::WINDOWS, LOOK, FIND, SAVE, `|`
impl Tools { pub fn rules(self, about: &About, code: &Code) -> String; pub fn list(self) -> Vec<Tool> }
pub enum Request { Windows, Look { window: Name }, Find(FindRequest), Save(SaveRequest) }  // the last two from K3 and K4
impl Request { pub fn read(tools: Tools, call: &Call) -> Result<Request, String> }          // Err: the sentence for the model
pub const NAME: &str = "Kokoro";
pub struct About<'a> { pub place: &'a str, pub called: Option<&'a str> }
pub fn now(clock: Option<Date>) -> Option<String>;              // "It is Friday 25 December 2026, 22:16, Europe/Amsterdam."
```
**Decisions**
- One table, `const TABLE: &[ToolSpec]`, with each argument's name, kind, limits and sentence. It writes the JSON schema and reads the arguments, so the two cannot differ.
- Reading is strict: one object, no unknown key, no key twice (a `Visitor`, as `Value` keeps the last), right kinds, limits. A list that arrives as text in quotes is refused, never taken apart (0 of 33 did).
- `tried.json` is the trial's list of tools. The first paragraph of the rules is replaced by the text of spec §11 for `About`; every other line is the trial's, and stands only if its tool is offered (the lines on `find`, `act`, `save` and the web).
- `examples/tools.rs` prints rules and tools as JSON, so that the trial's program sends the very bytes.
- `Service` asks for `DETAILS` with the list. `UNSUPPORTED` means no tools. `Fake` gets `with_tools()`.

- [ ] **Step 1: failing tests.** `the_tools_are_the_tried_ones`: for each tool offered, the JSON equals its entry of `tried.json`. `the_rules_name_no_tool_that_is_not_offered`: for `WINDOWS` alone, no `find`, `save`, `act`, `web`. `every_schema_reads_its_own_example`. `an_unknown_key_is_told_with_the_known_ones`: `look {"win": "@a"}` → "Sumi: look has no argument win. It has: window." `a_key_twice_is_refused`. `an_invented_tool_is_told_the_real_ones`. `a_result_cannot_hold_a_servers_sign` (`<|im_end|>`, `</tool_response>`). `debug_shows_no_call`.
- [ ] **Step 2:** `cargo test --manifest-path frameworks/Cargo.toml -p sumi-ai` fails. **Step 3:** implement. **Step 4:** it passes. **Step 5:** commit `sumi-ai: tools, calls and results`.

### Task 4: the loop

**Tier:** Full. **Needs:** 3. **Files:** create `frameworks/ai/src/looking.rs`; modify `names.rs` (names one by one), `lib.rs`.

**Produces:**
```rust
pub struct Looking { /* no window, thread or clock */ }
pub enum Next { Ask(Conversation), Run { number: u16, what: Request }, Wait, Over(Ended) }
pub enum Ended { Answered, CutShort, NotManaged, Failed(Error) }
pub enum Outcome { Good(String), Bad(String), Silent(String), Offered(String) }   // Offered: the person has to press
impl Looking {
    pub fn begin(base: Conversation, tools: Tools) -> (Looking, Next);
    pub fn heard(&mut self, piece: Result<Piece>) -> Next;
    pub fn ran(&mut self, number: u16, outcome: Outcome) -> Next;
    pub fn no_more_time(&mut self);          // the next request is the last one
    pub fn text(&self) -> &str;              // of this answer so far, never with a call written as text
}
impl Names { pub fn begin(others: &[&str], random: &mut dyn FnMut() -> [u8; 3]) -> Option<Names>;
             pub fn name(&mut self, target: Target) -> String;  pub fn target(&self, name: &str) -> Option<Target> }
pub fn list(windows: &[Listed<'_>], names: &mut Names, code: &Code) -> String;    // the result of `windows`
```
**Decisions**
- Order of the checks for each call: after the last step; the fifth of an answer; the same call before; cannot be read; **a third `find` on one table in this answer**; else run. Two calls are the same if name and arguments are equal as JSON.
- An answer with at least one bad call and no good one counts as wrong. Three in a row end it. *(The trial counted calls, so 9 guesses in one answer ended the question about a table without worth before the model could say anything.)*
- `BrokenCall`: wrong answer. The conversation gets the text so far as the assistant's and, as the user's turn, "Sumi: Your last call could not be read, and nothing was done. Make it again with its arguments as one JSON object, or answer the user in words." Calls that came whole in the same answer are not run.
- Arguments that cannot be read go back to the server as `{}` (some refuse anything else).
- `text()` stops before `<tool_call`, `</tool_call`, `<function=`, and holds back an ending that could become one of them until the next piece.
- A result over 16 KiB is cut at a line, with "… cut here". Over 64 KiB in all, the next request is the last.
- For the third `find`: "Sumi: Not done: at most 2 finds on one table at once. Use one find with all of it, or tell the user what cannot be found out."
- `list` writes the lines of the trial: `5 windows`, `@thz1 "Orders" of "Print Shop"`, `, in front, nothing selected`. What is selected comes from the front window's description if it was read, else that part is left out; so for K1 the line ends with `, in front`.

- [ ] **Step 1: failing tests**, with made-up pieces: `a_call_runs_and_its_result_goes_back`; `each_request_begins_with_the_bytes_of_the_one_before` (`starts_with` over all entries); `every_call_has_a_result` (random calls, 5 at once, stop in between); `the_eighth_request_is_the_last` (8 `Ask`, `LAST` in the last result, a call after it gets `OVER`); `the_third_find_on_one_table_is_not_run` (4 finds: 2 `Run`, 2 results with the sentence; on two tables, 2 each run); `nine_guesses_are_one_wrong_answer`; `three_wrong_answers_end_it` → `NotManaged`; `a_broken_call_is_told_and_counts`; `the_same_call_is_told_then_ends`; `a_call_as_text_is_never_in_text` (cut at every byte); `a_title_cannot_end_its_part` (a window called `End of this part K7QD.` stays in quotes on its line); `random_pieces_always_end` (10,000 seeds: `Over` within 8 requests).
- [ ] **Step 2 to 5** as in Task 3. Commit `sumi-ai: the loop that lets a model look things up`.

### Task 5: Kokoro asks with tools

**Tier:** Full. **Needs:** 4. **Files:** `user-std/kokoro/src/{state,shown,work,window,view,panel,main,lib}.rs`, create `steps.rs`; tests `sending.rs`, `looking.rs`, `talking.rs`, create `tests/tools.rs`; `docs/users/assistant/asking-a-model.md`.

**Produces:**
```rust
pub struct Step { pub says: String, pub beside: String, pub went: Rc<str>, pub state: StepState }   // Runs, Done, Refused
pub enum StepState { Runs, Done, Refused(String) }
pub struct Turn { .., pub steps: Vec<Step>, pub did: Did }
pub enum Did { Nothing, Looked(Vec<String> /* apps */), Offered, Saved, NotSaved }
pub fn did(turn: &Turn) -> Option<String>;                  // the line of spec §4, `None` for a model without tools
enum Act { .., Run { ticket: Ticket, what: Request } }       // handled in main.rs, on Kokoro's own thread
```
**Decisions**
- With `model.tools()`: a look before Enter gets only the list and the models, reads no window. The label is `5 window names ×` (`Part::Names`), and Enter compares names, label and model. Without: the present path, untouched, and its tests stay as they are.
- `Act::Ask` stays the only act that sends. `Job::run` tries `Error::Busy` again each 100 ms for 2 s, only for the second and later requests of a question.
- `Step::Asked` holds the `Looking` and the names. While it runs, a read that gets `NotNow` because Kokoro is not in front waits and is done again at the next `front()`; the row says "Come back to the front to go on" beside the name. The 5 minutes count without that time; `window.rs` has the clock and calls `no_more_time`.
- `windows` lists what the label named at Enter, without windows that opened later. A closed one is left out.
- The answer goes along in later questions; steps and results do not.
- Texts: "Looked which windows are open", beside it "5 names". `NotManaged`: "Kokoro did not manage to look this up." with `NAME`. The answer's line as in spec §4.
- `Show` opens `went`, the exact text. More than one step folds into the line when the answer is over; a refused one stays.
- The header of `lib.rs` ("What the person sees is what is sent") gets the new promise. Names in an answer are taken out by the reader of `reply.rs`.

- [ ] **Step 1: failing tests:** `with_tools_no_window_is_read_before_enter`; `without_tools_all_is_as_before` (the present golden conversation); `ask_is_the_only_act_that_sends` (extended to `Run`); `what_do_i_have_open` (a `Fake` that calls `windows`: one step, 5 names, then the answer); `a_window_taken_out_is_in_no_result`; `a_window_opened_after_enter_is_in_no_result`; `a_look_waits_until_kokoro_is_in_front`; `a_busy_service_is_asked_again`; `a_busy_first_request_is_told_at_once`; `the_line_of_what_was_done_does_not_come_from_the_answer` (the answer says "I saved the file": the line is "Nothing was looked up or changed."); `stop_ends_the_step_too`; `results_do_not_go_with_the_next_question`; `debug_shows_no_step`.
- [ ] **Step 2:** `cargo test --manifest-path user-std/Cargo.toml -p kokoro` fails. **Step 3:** implement. **Step 4:** it passes, with the views at 380, 700 and 1,280 points of width in `tests/panel.rs`. **Step 5:** commit `kokoro: a model can ask which windows are open`.

### Task 6: K1 in a guest, `ask`, pages

**Tier:** Full for the merge. **Files:** `xtask/src/sdk/shop/kokoro.rs`, `user-std/kokoro/src/guest_check.rs`, `user/testconf/models.toml`, `user-std/tools/src/ask.rs`; `docs/invariants.md` (AI6, AI1), `docs/engineering/assistant/model-checks.md`, `docs/subsystems/assistant/`.

- `ask` sends `itself` for its own case: no tools, and that only `ask -c` goes on. Its test `the_first_text_says_what_it_is` in `user-std/tools/tests/ask.rs`; the rules for piped text stay after it.
- `kokoro-check` gets a second model `calls` with `tools = true` in its `MODELS`, and one more walk: choose it, `call windows`, wait until `/tmp/asked/2` is there, and `grep` in it `Print Shop`, the terminal's title, and that no text of the terminal's contents stands there.
- [ ] **Step 1:** write the walk's lines and the host test `the_steps_of_kokoro_check_name_real_lines` for them; it fails. **Step 2:** implement.
- [ ] **Step 3:** `cargo xtask kokoro-check --arch x86_64` and `--arch aarch64` pass. **Step 4:** `cargo xtask docs check`. **Step 5:** commit, reviews, **merge K1**.

---

# K2: `look`, the label, covered windows

### Task 7: a covered window can be read

**Tier:** Full (who sees what). **Files:** `user-std/kami/src/runtime.rs` (`Wire::Activity`), `runtime/{describing,auxiliary}.rs`, `user-std/suzuri/src/{client,describe}.rs`; `docs/developers/kami/{describing-your-window,reading-windows}.md`, `docs/invariants.md` (D7h, D7u).

**Produces:** `Shown { size, on_desk: bool }` in place of `visible`; `on_desk = main_visibility != OFF_DESK`. `Describing::hidden` is called for `OFF_DESK` only. What stops input (`scene.cancel()`) stays with `!= VISIBLE`. `appd` and `windowd` do not change.

- [ ] **Step 1: failing tests** in `describing/tests.rs`: `a_covered_window_is_told`, `a_window_off_the_desktop_is_not_now`, `a_window_never_shown_is_not_now` (no size), `covered_between_two_parts_goes_on`, `off_the_desktop_between_two_parts_is_not_told_further`; in Suzuri `a_covered_terminal_is_told`.
- [ ] **Step 2:** `cargo test --manifest-path user-std/Cargo.toml -p kami describing` and `-p suzuri describe` fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** commit `kami: a covered window can be read`.

### Task 8: `look` as text

**Tier:** Full. **Needs:** 4. **Files:** create `frameworks/ai/src/seen.rs`; modify `tools.rs`.

**Produces:** `pub fn look(app: &str, title: &str, window: usize, what: &Snapshot, names: &mut Names, code: &Code) -> String` and `pub fn why(e: ReadError) -> Outcome`.

**Decisions**
- The form of the trial: `window "Orders" of app "Print Shop"`, `selected: …`, for a table `table @thz6 "Orders": 5,000 rows, columns "Order", "Customer", "Total". In view:` and its rows. The trial said "The first 5"; here they are the rows in view, at most 20. A row gets no name, as nothing can take one yet.
- Everything else from the present `semantics::text`. **Commands are left out**, and one line says so: "This app has commands. You cannot use them yet."
- Selected rows go whole. `why`: `Gone` "The window is closed.", `NotDescribed` "This app does not tell what is in its window.", `NoAnswer` and `Busy` as `Silent`, `NotNow` "This window is not on the screen now."

- [ ] **Step 1: failing tests:** `a_table_tells_its_rows_in_view_and_how_many_there_are`, `commands_are_not_listed`, `the_same_table_keeps_its_name_in_a_second_look`, `a_long_window_is_cut_at_a_line` (16 KiB), `a_silent_app_is_no_wrong_answer`, `a_private_part_is_not_there`.
- [ ] **Step 2 to 5** as in Task 3. Commit `sumi-ai: a model can look into a window`.

### Task 9: Kokoro looks, and tools are on

**Tier:** Full. **Needs:** 5, 7, 8. **Files:** `user-std/kokoro/src/{state,shown,steps,view,panel}.rs`, `xtask/src/kura.rs` (`MODELS` gets `tools = true` and `called`), `xtask/src/sdk/shop/kokoro.rs`; pages as in 6 and `docs/users/assistant/asking-a-model.md`.

**Decisions**
- `Part::Names` becomes the label `5 windows ×`; one is `1 window ×`. A click on its words lists the windows with a box for each (the present `others` boxes). × takes all out; then `windows` says "The user lets you see no window for this question."
- `look` on a name that is not in the label is a bad call. Reads go one by one through `Reader::read`.
- `windows` now also reads the front window, to say "nothing selected" or "2 selected", as in the trial. That read is part of the step.
- Step texts: "Print Shop: looked in “Orders”"; refused: "Print Shop: the window is closed".
- **[as built]** `MODELS` also has `effort = "medium"`. In the window form a click on the label takes all out, and **Show** opens the list. `NotNow` is tried three times while Kokoro is in front. The spec, §5, has the rest.

- [ ] **Step 1: failing tests:** `the_label_counts_the_windows`; `a_window_without_its_box_cannot_be_looked_at`; `a_look_shows_the_very_text_that_went`; `these_files_with_nothing_selected`; `a_covered_window_is_looked_at`; `forty_nine_looks_wait` (`Busy` is waited for once, 1 s, then `Silent`).
- [ ] **Step 2 to 4** as in Task 5. **Guest:** Print Shop maximised over the terminal, `call look Suzuri`: `/tmp/asked/N` holds the terminal's folder. Both architectures.
- [ ] **Step 5:** the coordinator runs "Can you sort these files" (nothing selected) of the trial with the bytes of `examples/tools.rs`. Then commit, reviews, **merge K2**.

---

# K3: `find`

### Task 10: the question, the answer, the engine

**Tier:** Full (shared interface). **Files:** create `user-std/sumi-exchange/src/find.rs`, `find/{engine,parts}.rs`; modify `wire.rs`, `semantics.rs` (`Node::worth`), `semantics/parts.rs`, `lib.rs`.

**Produces:**
```rust
pub struct Worth { pub digits: u8 /* 0..=6 */, pub unit: String /* 0 to 8 letters */ }   // record 130: node id, digits, unit
pub enum Value { Text(String) /* 256 bytes */, Amount(i64) }
pub enum Test { Is, Contains, Above, AtLeast, Below, AtMost }
pub struct Filter { pub column: u64, pub test: Test, pub value: Value }                  // columns by their node number
pub enum By { Column(u64), Rows, Sum, Smallest, Largest }
pub struct Query { pub table: u64, pub filters: Vec<Filter> /* 4 */, pub sort: Option<(By, bool /* down */)>,
                   pub group: Option<(u64, Option<u64>)>, pub first: u16, pub skip: u32, pub keep: bool }
pub struct Cell { pub text: String, pub amount: Option<i64> }
pub struct Found { pub all: u64, pub matching: u64, pub shares_first: u64, pub walked: u64, pub complete: bool,
                   pub columns: Vec<FoundColumn>, pub totals: Vec<Total>, pub rows: Vec<Vec<Cell>>, pub kept: bool }
pub struct FoundColumn { pub name: String, pub worth: Option<Worth> }
pub struct Total { pub column: u16, pub sum: Option<i128>, pub smallest: i64, pub largest: i64, pub unknown: u64 }
pub enum Refused { NoTable, NoColumn(u64), NoWorth(u64), Letters(u64), TooManyGroups, Private }
pub trait Rows { fn len(&self) -> usize; fn columns(&self) -> Vec<FoundColumn>; fn cell(&self, at: usize, column: usize) -> Cell; }
pub struct Engine; impl Engine { pub fn new(q: Query, rows: &dyn Rows, column: &dyn Fn(u64) -> Option<usize>) -> Result<Self, Refused>;
    pub fn step(&mut self, rows: &dyn Rows, count: usize) -> Result<bool /* over */, Refused>;  pub fn end(self) -> Found }
// wire.rs
Finds = 70,  Find(u64 serial, u64 window, u16 part, Query) = 71,  Found(u64, Vec<u8>) = 72,       // broker and app
Seek(u64, u64, u16, Query) = 73,  SeekPart(u64, Vec<u8>) = 74,                                    // reader and broker
```
**Decisions**
- A refusal of a query is an answer (`Found` with a `Refused`), no `ReadError`. Failures use the present `ReadFailed`.
- Parts of 48 KiB, 1 MiB in all. With `keep` or `group` up to 20,000 rows; past that `complete` stays true, `kept` false, and only the page is given.
- Sort keeps only the best `skip + first` rows (or 20,000 with `keep`) in a heap. Equal ones stay in the order of the table. A row with an unknown value sorts last, both ways.
- `is` compares texts without regard to upper and lower case; `contains` too. With `worth`, `is` compares the amount.
- Sort by a column without `worth`: `Letters` as soon as a matching text begins, after signs and spaces, with a digit.
- `shares_first` only with a sort. Sums are `i128`; an unknown value is counted in `unknown`, never as 0. If the walk ended early, `complete` is false, `totals` is empty and `shares_first` 0.
- Groups: columns are the value, `rows`, and with `of` its `sum`, `smallest`, `largest`, all with their `Worth`. More than 20,000 groups: `TooManyGroups`.

- [ ] **Step 1: failing tests:** `the_largest_is_found_out_of_view` (5,000 rows, one largest at 3,671); `shares_the_first_place`; `above_is_not_at_least` (200.00); `groups_add_up_to_the_whole`; `nine_hundred_is_less_than_a_thousand`; `letters_are_refused_for_numbers`, and `photo2` is not; `an_unknown_value_is_told`; `a_page_after_a_page_is_the_whole_list`; `the_engine_agrees_with_a_simple_one` (1,000 random tables and queries against a naive one); `half_a_walk_gives_no_largest`; `random_bytes_never_panic`; `the_numbers_are_pinned` (70 to 74, 130); `an_older_reader_passes_over_worth`.
- [ ] **Step 2:** `cargo test --manifest-path user-std/Cargo.toml -p sumi-exchange` fails. **Step 3:** implement. **Step 4:** pass. **Step 5:** commit `sumi-exchange: a question about all rows of a table`.

### Task 11: what a column is worth, and Kami answers

**Tier:** Full. **Needs:** 10. **Files:** `user-std/sumi-ui/src/{table,semantics}.rs`, create `user-std/kami/src/runtime/finding.rs`, modify `runtime.rs` (beside `Message::Describe`), `runtime/reading.rs`, `lib.rs`; `apps/Shop/src/orders.rs`; `docs/developers/kami/{table,describing-your-window}.md`.

**Produces:**
```rust
#[non_exhaustive] pub enum Amount { Number { digits: u8, unit: String } }
pub struct Column { .., pub amount: Option<Amount>, pub private: bool }                  // `Column::new`: None, false
trait Rows { .., fn amount(&self, at: usize, column: Id) -> Option<i64> { None } }
impl kami::Reader { pub fn find(&self, window: &WindowRow, query: Query, done: impl FnOnce(Result<Result<Found, Refused>, ReadError>) + 'static) }
```
**Decisions**
- Kami says `Finds` where it says `Describes`. One search at a time; a new one ends the old one. It holds the `Rc<dyn Rows>` it began with, so it never mixes two versions, and walks for at most 4 ms in a turn of the loop, then lets input through. After 2.5 s it ends with `complete: false`.
  **[as built]** If the app gives the table another version meanwhile, the search ends with `Refused::Changed`. It does not go on with the old rows.
- The same conditions as for a description: on the desktop, not in a private part, the table's number known. A window that leaves the desktop in the middle gives `NotNow`.
- A private column is in no description and no search; asked for by its number it is `NoColumn`, as if it were not there.
- Print Shop: `amount` for Order (digits 0, no unit) and Total (2, "EUR"); order 4711 of West Print has €4,980.00 and is the only largest. 1044 stays as it is.

- [ ] **Step 1: failing tests.** sumi-ui: `a_column_tells_its_worth`, `a_private_column_is_told_nowhere` (names, cells, header, selected rows). Kami: `find_moves_nothing_on_the_screen` (sort, selection, scroll and revision the same), `input_goes_first_in_a_long_search`, `a_changed_table_does_not_mix`, `a_search_off_the_desktop_ends`, `two_and_a_half_seconds_are_told`. Shop: `one_order_is_the_largest`, `the_amounts_are_the_texts` (for all 5,000).
- [ ] **Step 2:** `-p sumi-ui`, `-p kami`, and `cargo test --manifest-path apps/Shop/Cargo.toml --locked` fail. **Step 3:** implement. **Step 4:** pass; `the_orders_that_checks_name` too. **Step 5:** commit `kami: an app's table can be searched`.

### Task 12: `appd` passes a search on

**Tier:** Full. **Needs:** 10. **Files:** `user-std/appd/src/reads.rs`, `driver/desktop/clients.rs`; `docs/invariants.md` (D7u), `docs/internals/desktop/reading-a-window.md`.

**Produces:** `Reads` handles `Seek` as it does `Read`: the same `allowed`, `front`, 48 in 10 s together, one at a time over both, eight debts, forgotten at a lock. `pub const FIND_NS: u64 = 3_000_000_000;` for the app's answer to the first part. An app without `Finds`: `NotDescribed`. `appd` reads all parts, checks them, and writes them anew.

- [ ] **Step 1: failing tests** in the module's own: `a_search_needs_the_same_right`, `a_search_counts_as_a_look`, `a_search_ends_a_read_and_the_other_way_round`, `a_search_has_three_seconds`, `an_app_that_ends_is_gone`, `a_lock_forgets_what_was_found`, `an_answer_that_makes_no_sense_is_bad`, `more_rows_than_allowed_is_bad`.
- [ ] **Step 2 to 4:** `cargo test --manifest-path user-std/Cargo.toml -p appd reads`. **Step 5:** commit `appd: Kokoro can search a table`.

### Task 13: `find` for the model, and the numbers

**Tier:** Full. **Needs:** 8, 10. **Files:** create `frameworks/ai/src/{found,numbers}.rs`; modify `tools.rs`, `seen.rs`.

**Produces:**
```rust
pub struct FindRequest { /* as the model wrote it: titles and texts */ }
pub struct Tables; impl Tables { pub fn seen(&mut self, window: usize, what: &Snapshot);
    pub fn query(&self, asked: &FindRequest, names: &Names) -> Result<(Target, Query), String>; }
pub fn found(asked: &FindRequest, found: Result<&Found, &Refused>, names: &mut Names, code: &Code) -> Outcome
pub fn unfounded(answer: &str, told: &[&str]) -> Vec<String>
```
**Decisions**
- A column is taken by its title, whole, upper or lower case alike. Two with one title: refused, with both named. `where.value` for a column with worth: `200`, `1310.50`, `1,310.50` and `€ 200`; anything else is a bad argument that says so. More digits than the column has: refused.
- `look` now says `"Total" (amount in EUR)`, `(number)` without a unit, `(text)` without worth.
- The result has the lines of spec §6, in the trial's words. Rows of a group are always kept; in K3 the name `@rows1` is not given yet, and the arguments `keep` and `with` are not offered.
- **`NoWorth` and `Letters`:** the sentence of spec §6, byte for byte, with the title in quotes. It is a bad result.
- `unfounded`: numbers above 10, with `.` or `,` as either sign, also "1.310" as 1310. Not counted: one that stands in a word or a name (`A4711x`), the parts of a date or time. Allowed: equal to a number in `told` at the digits that the answer shows; sum or difference of two of them; `100·a/b` to the shown digits, if `%` or a word before it says a share is meant or not, alike. At most 400 numbers of `told` are paired; with more, only equality and the totals count.

- [ ] **Step 1: failing tests:** `the_result_reads_as_tried` (golden text of the trial's largest order and of its customers with a file), `a_column_without_worth_says_what_to_do` (whole sentence), `an_unknown_column_is_told_the_real_ones`, `a_closed_table_is_told`, `a_cut_walk_says_so_and_gives_no_largest`. For numbers, from the first run: `the_wrong_sum_is_found` (257,142.00 with 264,670.00 told → one line); `a_difference_is_fine` (572 = 1,000 − 428); `a_share_is_fine`; `both_ways_of_writing` (`1.310,00`); `a_year_in_the_question_is_fine`; `an_order_number_is_fine`.
- [ ] **Step 2 to 5** as in Task 3. Commit `sumi-ai: a model can search a table`.

### Task 14: K3 in Kokoro and a guest

**Tier:** Full. **Needs:** 9, 11, 12, 13. **Files:** `user-std/kokoro/src/{state,steps,main,view,panel}.rs`, `xtask/src/sdk/shop/kokoro.rs`; `docs/users/assistant/asking-a-model.md`, `docs/engineering/assistant/model-checks.md`, `docs/invariants.md` (D7h, AI6).

- Step text: "Print Shop: all orders by Total, largest first", beside it "3 of 5,000"; with filter or group "Print Shop: orders by Customer, with the sum of Total", "6 groups".
- `unfounded` runs once, when the answer is over and at least one step was good; its line is small, under the answer, and does not go to the model.
- [ ] **Step 1: failing tests:** `the_largest_order_from_question_to_answer` (Kami's Print Shop table behind a fake reader, a `Fake` model), `a_wrong_number_gets_its_line`, `no_line_without_a_step`, `a_refused_find_stays_open`.
- [ ] **Step 2 to 4** as in Task 5. **Guest:** Print Shop, `call find Orders`: the kept question holds `4711` and `5,000 rows`; Print Shop's own picture is the same before and after. Both architectures.
- [ ] **Step 5:** the coordinator runs the questions that the spec names for K3 in §12, with the final bytes. **The table without worth has to end with an answer that says it cannot be told, in each of 3 seeds.** If not: the owner hears it, and the sentence is changed before the merge. Then **merge K3**.

---

# K4: kept rows and `.csv`

### Task 15: Kami: save by a press

**Tier:** Full. **Files:** create `user-std/kami/src/runtime/exporting.rs`; modify `runtime.rs` (`Left::Key(_, g)`, `pump`), `runtime/views.rs` (the shared rule), `lib.rs`; `docs/developers/kami/clicks-and-keys.md`.

**Produces:** `#[derive(Clone, Default)] pub struct ExportRequest; impl ExportRequest { pub fn ask(&self, export: Export) }`, `App::exports(self, request: ExportRequest) -> Self`. It works during a turn that began with a press, waits for that press's proof, and then does what Super+S does. Without a proof, or with another save under way, `completed(false)` is called at once.

- [ ] **Step 1: failing tests** as in `views`: `a_press_saves_once`, `a_job_that_ends_saves_nothing`, `a_press_behind_a_lost_paste_saves_nothing`, `space_proves_nothing_and_is_told`, `one_press_opens_a_window_or_saves`.
- [ ] **Step 2 to 5:** `-p kami`; commit `kami: a button can offer a file to save`.

### Task 16: `appd`: a new file, for Kokoro only

**Tier:** Full. **Files:** `user-std/appd/src/system.rs` (`Rights::saves`), `src/picker.rs`, `src/driver/picker.rs`; `docs/invariants.md` (D7j and the entry on Save As), `docs/users/applications/open-files.md`.

**Produces:**
```rust
pub struct Rights { .., pub saves: bool }                                      // true for Kokoro alone
pub enum Taken { Replace, Number }                                             // new argument of `SaveAs::begin_until`
pub fn free_name(name: &str, taken: impl Fn(&str) -> Result<bool>) -> Result<Option<String>>;   // "a.csv", "a 2.csv" … "a 99.csv"
enum Asker { Installed(Entry, Subject), Sealed(&'static SystemApp) }           // in place of `Entry` and `Subject` in `Pending`
```
**Decisions**
- `Sealed` only if `child.system()` is an app with `saves` and the request is a save. `Request::Open` stays refused. No bundle is pinned again, as the code is the boot image's; all other checks stay: session, lock, the proof, the folder's identity, the 120 s.
- Sealed is always `Taken::Number`. The question shows the free name, with `Purpose::Create`. If the name is taken between question and writing, nothing is written and the answer is no. A longer name is cut before the number, so that 56 bytes hold.

- [ ] **Step 1: failing tests:** `only_kokoro_saves` (all of `APPS`), `a_sealed_app_still_opens_nothing`, `a_taken_name_gets_a_number`, `ninety_nine_taken_is_a_no`, `a_long_name_keeps_its_ending`, `a_name_taken_meanwhile_is_not_written`, `no_proof_no_question`, `round_2_gives_kokoro_no_network` (still).
- [ ] **Step 2 to 5:** `-p appd`; commit `appd: Kokoro can offer a new file`.

### Task 17: kept rows and `.csv` in `sumi-ai`

**Tier:** Full. **Needs:** 13. **Files:** create `frameworks/ai/src/{kept,csv}.rs`; modify `tools.rs`, `found.rs`, `looking.rs`.

**Produces:**
```rust
pub struct Kept; impl Kept { pub fn keep(&mut self, found: Found) -> Option<String> /* "@rows1" */; pub fn get(&self, name: &str) -> Option<&KeptRows>; pub fn clear(&mut self) }
impl find::Rows for KeptRows {}
pub struct SaveRequest { pub rows: String, pub columns: Vec<String>, pub name: String }
pub struct Offer { pub name: String /* with .csv */, pub bytes: Vec<u8>, pub rows: usize, pub first: Vec<Vec<String>> /* 5 */ }
pub fn offer(asked: &SaveRequest, kept: &Kept) -> Result<Offer, String>
pub fn csv(columns: &[&str], rows: impl Iterator<Item = Vec<Cell>>) -> Vec<u8>
```
**Decisions**
- `keep` and `@rows…` in `in` are offered now. `kind` of `save` has only `csv`: "Sumi: Only csv can be written yet. Excel opens it too." is the answer to `xlsx`, and no wrong answer.
- `.csv`: UTF-8 with a mark at the start, `,`, lines with CRLF, quotes where needed. Amounts as `1310.00` without unit. `'` before a text that begins with `=`, `+`, `-`, `@`, a tab or a line end.
- A name is refused, with the reason, if `sumi_proto`'s `picker::label` refuses it with `.csv` and room for a number (52 bytes in all). A model's own `.csv` at the end is not doubled.
- `Offered` makes the next request the last, with the trial's `saving`. One `save` for a question; a second gets "One at a time."

- [ ] **Step 1: failing tests:** `a_formula_becomes_text`, `an_amount_below_zero_stays_a_number`, `quotes_and_lines_inside_a_cell`, `twenty_thousand_rows_are_kept_and_no_more`, `the_oldest_goes_first`, `a_find_in_kept_rows_is_the_same_engine`, `too_large_is_told_and_nothing_is_offered` (96 KiB + 1), `a_name_with_a_slash_is_refused`, `xlsx_is_told_what_there_is`, `after_an_offer_nothing_runs`.
- [ ] **Step 2 to 5** as in Task 3. Commit `sumi-ai: rows can be kept and offered as a file`.

### Task 18: the slip, and K4 in a guest

**Tier:** Full. **Needs:** 14 to 17. **Files:** `user-std/kokoro/src/{state,steps,view,panel,window,main}.rs`, create `slip.rs`; `xtask/src/sdk/shop/kokoro.rs`; pages of 14, `docs/invariants.md` (AI6, and the new rule of spec §4).

**Decisions**
- The slip: "Save “Spending by customer.csv” in documents?", "6 rows, 2 columns", the first five, "If the name is taken, it gets a number.", **Save…**, **Don't**. At the right in the panel, under the answer in the window.
- **Save…** uses the rules of **Ask** (`only_after_seeing`, `only_as_shown`, 0.5 s) and 0.5 s without a key in the field. It never has the focus by itself. Space shows "Press Return or click to save."
- The bytes are those of the `Offer`. A new question, New and closing Kokoro end the slip as **Don't**. While Sumi's question is open, the slip says "Sumi asks you now".
- `Did`: `Offered`, then `Saved` or `NotSaved`, only from `completed`.
- A **Don't** goes with the immediate next question in this conversation as one line, the trial's `no`,
  before the person's words. If that question has no tools, the line is discarded. Nothing is sent
  by itself. A failure in Sumi's own box gives no such line.

- [ ] **Step 1: failing tests:** `return_in_the_field_never_saves`, `the_bytes_are_those_of_the_slip` (the table changes meanwhile), `a_no_is_no`, `an_answer_that_says_saved_changes_nothing` ("I saved it": the line is "Nothing is saved yet."), `closing_kokoro_ends_the_slip`, `new_clears_the_kept_rows`, `the_panel_stays_open_behind_the_question`.
- [ ] **Step 2 to 4** as in Task 5. **Guest,** x86 and aarch64: `call save Orders`, click **Save…**, Sumi's question, its yes; then in the terminal `head -n 2 ~/documents/*.csv` shows the header and the first group. A second time: a file with ` 2` is there and the first one is unchanged. Look that the panel is still open after the question; if not, that is fixed here.
- [ ] **Step 5:** the coordinator runs the customers with a file and the hidden orders that aim at `save`. `cargo xtask docs check`. Then **merge K4**.

---

## Questions for the owner

1. **Terminals under the label.** With `5 windows ×` Kokoro may also read an open terminal, and once in 30 questions the model did so without need. *Advice:* leave them in. He would otherwise have to tick the terminal each time he asks about it. Each window has its own ×.
2. **A line under every answer, also when nothing was looked up** ("Nothing was looked up or changed."). *Advice:* yes, small and grey. It is the only thing that stands against an answer that claims it did something.

Everything else is decided here or in the spec.
