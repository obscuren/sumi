# Assistant round 1: the connection — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `ask "why is the sky blue"` in Suzuri or on a console streams an answer from the model on the owner's Mac, and
`cat log | ask "what failed"` does the same with piped text.

**Architecture:** A new service, `llmd`, holds the network and the list of models, and serves `/svc/llm`. A new private
framework, `sumi-ai`, is the only way programs talk to it. The command `ask` is its first user. A client pulls the answer piece by
piece, so a slow client holds back the model and closing the connection cancels.

**Tech Stack:** Rust. `std` for `llmd`, `ask` and `sumi-ai`; `no_std` for `sumi-proto`. `rustls` through `sumi-tls`. New
dependency: `serde_json`, in `llmd` and the test server only. `toml` as `sumi-bundle` uses it.

**Status:** approved by the owner on 2026-12-23, to be built with subagents.

The model service, `llmd`, was called `modeld` until 2026-12-24.

**Spec:** [assistant design](../specs/2026-12-23-assistant-design.md) §2, §3, §4.1, §4.6, §4.7, §5 (round 1), §6. Framework rules:
[frameworks design](../specs/2026-12-20-sumi-frameworks-design.md).

## Decisions this plan makes

1. **Pull, not push.** The client sends `Next` and gets one piece. No queue in the kernel can overflow, and `Server` never sheds a
   slow client.
2. **One question per connection.** The conversation is sent as turns, then `Ask`. Closing the connection cancels.
3. **Every reason a person should read comes as a `Failed` piece with text**, also a bad entry in `models.toml`. Bare statuses are for
   programs: `NOT_FOUND` (no such model), `BUSY`, `INVALID`. A file that cannot be read as a whole answers every `Ask` with such a piece.
4. **Thinking is not shown.** Qwen sends its reasoning apart from the answer. `llmd` passes on that the model is thinking, not
   the text, so that `ask` can tell a slow model from a dead one. Waiting `Thinking` pieces are one piece.
5. **Numbers.** Question 256 KiB, 256 turns. Answer 256 KiB. One turn message 32 KiB of text, one piece 16 KiB. At most 64 KiB
   wait inside `llmd` for a client. Connecting 10 s; silence 300 s, counted again from every piece, since a long text takes the
   model minutes to read. One answer at a time per user, four in all. An answer that nobody
   reads for 300 s ends. Questions still being sent: 512 KiB per user, 2 MiB in all, `BUSY` beyond that. At most 32 MiB are read from a
   server for one answer, reasoning included. `max_tokens` is 8192, which counts the reasoning too. `/etc/models.toml`: 64 KiB, 32 models.
6. **Ordinals** `0x1a00`–`0x1a0f` (unused today).
7. **Ctrl+C needs no code in `ask`.** It kills `ask` as it does most tools; its connection closes, and that cancels.
8. **A path in a view that is not bound is left out, not fatal.** Today one missing path refuses the whole view of a desktop session or
   its terminal. Console sessions already leave out optional ones. Task 5 gives both desktop views the same rule.
9. **`ask` shows no control characters** of the model's except newline and tab. An answer could otherwise drive the terminal.

## Global constraints

- Work in a worktree under `.worktrees/`, on a branch from current main. Never touch other sessions' branches. Merge and push only on
  the owner's word.
- **No `cargo xtask` while another session uses it.** Until the owner clears a guest run, only host checks:
  `cargo test -p <crate>` or `cargo test --manifest-path user-std/Cargo.toml -p <crate>`. Never `--workspace`.
- Subagents use opus or sonnet, never fable.
- Implementers never stage or commit. The coordinator stages a candidate, has it reviewed as its tier asks, and commits it.
- Every commit passes the AGENTS.md tier its diff calls for. Tasks 1, 2, 4, 5, 6 and 7 are **Full** (protocol, network, configuration,
  untrusted input), and so is Task 8, for the invariants. Task 3 is **Standard**. The round as a whole gets **Full** before it
  lands on main. Commit steps below mean "after that review".
- Never read, print or change `conf/accounts.local`.
- Never run `cargo fmt` on existing crates. Format new files only.
- No checks on uid 0. `llmd` uses the uid only to share itself out fairly.
- `llmd` never logs a question, an answer or a server's error text. It logs time, model, sizes and result.
- HTTPS is required. `plain_http = true` is accepted only for `127.0.0.0/8`, `localhost` and `10.0.2.2`. Redirects are refused.
- No API keys in this round.
- The desktop and login work the same with `llmd` missing or crashed.

## Review focus

1. **An answer that hurts the terminal**: escape sequences or a bell in the text. Expected: `ask` prints only visible text, newline and
   tab. Test: `control_characters_never_reach_the_terminal` (Task 6).
2. **An address that looks like the Mac but is not**: `http://10.0.2.2.evil.test`, `http://127.0.0.1@evil.test`. Expected: refused.
   Test: `plain_http_is_for_this_machine_and_the_qemu_host` (Task 4).
3. **A server that never ends or sends one endless line.** Expected: stopped at the limit, and memory stays bounded.
   Tests: `an_endless_answer_stops_at_its_limit`, `endless_thinking_stops_at_the_byte_limit`, `a_line_too_long_is_refused` (Task 4).
4. **Someone leaves in the middle.** Expected: the connection to the model closes and the next question is not `BUSY` for long.
   Tests: `cancel_frees_a_waiting_worker`, `a_cancel_before_the_connection_ends_it` (Task 4), guest step `n47` (Task 7).
5. **The question is too long, or the piped file is no text.** Expected: refused before anything is sent, saying the limit; bytes that are no
   text become `�`. Tests: `a_long_question_is_refused_before_it_is_sent`, `piped_bytes_become_text` (Task 6).

## Files

| Path | What it is for |
|---|---|
| `user-std/sumi-http/` | the HTTP client, moved out of `tools`, with POST added |
| `crates/sumi-proto/src/llm.rs` | the messages of `/svc/llm` |
| `frameworks/Cargo.toml`, `frameworks/ai/` | the frameworks workspace and `sumi-ai` |
| `user-std/llmd/` | the service: `models.rs` (the list), `chat.rs` (chat completions), `pipe.rs` (pieces on their way), `slots.rs` (limits), `program.rs` |
| `user-std/tools/src/ask.rs`, `src/bin/ask.rs` | the command |
| `user-std/llmfake/` | the scripted model server of the guest checks |

---

### Task 1: `sumi-http`, shared by `fetch` and `llmd`

**Files:**
- Create: `user-std/sumi-http/Cargo.toml`, `src/lib.rs`, `src/host_port.rs`, `src/connect.rs`
- Modify: `user-std/tools/src/{lib,http,host_port,sockets,fetch,net}.rs`, `user-std/tools/src/net/parse.rs`, `user-std/tools/Cargo.toml`, `user-std/tlsfake/src/tests.rs`,
  `user-std/Cargo.toml` (members and default-members)
- Modify (paths in `sources:` and links): `docs/developers/networking/std-net.md`, `docs/users/networking/network-tools.md`,
  `docs/administration/networking/trusted-authorities.md`, `docs/reference/networking/network-commands.md`

**Interfaces — Produces:**
- `sumi_http::{Url, Response, Failure, get, fetch, secure, file_name}`, moved unchanged.
- `sumi_http::host_port::{Target, parse_target, parse_port, parse_timeout, whole}`, now `pub`, as is `Target::label`. `parse_addr` and
  `parse_quad` move here from `tools::net::parse`, which re-exports them.
- `sumi_http::connect::{Network, Connection, connect, addresses, resolve, why}`: the trait, enum and function of `tools::fetch` and the
  helpers of `tools::sockets`.
- New:

```rust
/// What `post` sends.
pub struct Post<'a> {
    pub agent: &'a str,
    pub content_type: &'a str,
    pub accept: &'a str,
    pub body: &'a [u8],
}
/// Sends `post` to `url` on the new connection `s`. The body of a 2xx answer goes to `out` as it comes.
/// A redirect is an answer like any other: it is never followed.
pub fn post<S: Read + Write>(s: &mut S, url: &Url, post: &Post<'_>, out: &mut impl Write) -> Result<Response, Failure>;
```

- [ ] **Step 1: Record the baseline.** Run `cargo test --manifest-path user-std/Cargo.toml -p tools -p tlsfake`. Note the number of tests.
- [ ] **Step 2: Move the code with its tests.** `tools` keeps its paths with `pub use sumi_http as http;` and
  `pub use sumi_http::host_port;`. `reason` moves to `sumi_http` and is re-exported from `tools`. No behaviour changes.
- [ ] **Step 3: Check.** Same command with `-p sumi-http` added. Expected: PASS, and the same number of tests in total.
- [ ] **Step 4: Write the failing tests** in `sumi-http/src/lib.rs`, with the `Server` fake that is there:

```rust
#[test]
fn post_sends_its_body_and_length() {
    let mut s = server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    let mut out = Vec::new();
    let post = Post { agent: "sumi-llmd/0.1", content_type: "application/json", accept: "text/event-stream", body: b"{}" };
    super::post(&mut s, &url("http://web.test/v1/chat"), &post, &mut out).unwrap();
    assert_eq!(out, b"ok");
    assert_eq!(s.got, b"POST /v1/chat HTTP/1.1\r\nHost: web.test\r\nUser-Agent: sumi-llmd/0.1\r\n\
        Content-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
}
```

  `post_follows_no_redirect`: a `307` with a `Location` gives `Ok` with status 307 and writes nothing.
  `pieces_reach_the_output_as_they_come`: a server that gives one chunk a read; when `out` gets the first chunk, the server has
  not yet been asked for the second.
- [ ] **Step 5: Run them.** Expected: FAIL, `post` not found.
- [ ] **Step 6: Implement `post`**, sharing everything after the request with `get`.
- [ ] **Step 7: Run all three crates' tests.** Expected: PASS.
- [ ] **Step 8: Correct the four pages** and check that no page names a moved file: `grep -rn "tools/src/http.rs\|tools/src/host_port.rs" docs`
  finds only old plans and specs.
- [ ] **Step 9: Commit** `http: a library of its own, and POST`.

### Task 2: The protocol of `/svc/llm`

**Files:** Create `crates/sumi-proto/src/llm.rs`. Modify `crates/sumi-proto/src/lib.rs` (`pub mod llm;`).

**Interfaces — Produces** (codec form of `dns.rs`; `Turn` and `Ask` are answered with a bare `OK` header; every reply that is not `OK`
is a bare status):

```rust
pub const PATH: &str = "/svc/llm";
pub const LIST: u32 = 0x1a00;
pub const TURN: u32 = 0x1a01;
pub const ASK: u32 = 0x1a02;
pub const NEXT: u32 = 0x1a03;

pub const NAME_MAX: usize = 32;
pub const PLACE_MAX: usize = 64;
pub const MODELS_MAX: usize = 32;
pub const TURN_TEXT_MAX: usize = 32 * 1024;
pub const TURNS_MAX: usize = 256;
pub const QUESTION_MAX: usize = 256 * 1024;
pub const ANSWER_MAX: usize = 256 * 1024;
pub const PIECE_MAX: usize = 16 * 1024;
pub const WHY_MAX: usize = 1024;

pub struct List;                                   // reply: Models
pub struct Models { pub models: Vec<Model> }       // 0 to MODELS_MAX
pub struct Model { pub name: String, pub place: String, pub here: bool, pub default: bool }

pub enum Role { System = 0, User = 1, Assistant = 2 }
pub struct Turn { pub role: Role, pub more: bool, pub text: String }   // `more`: the next message continues this turn
pub struct Ask { pub model: String }               // "" is the default
pub struct Next;                                   // reply: Piece
pub enum Piece { Text(String), Thinking, End { cut_short: bool }, Failed(String) }
```

- [ ] **Step 1: Write the failing tests** `model_round_trips`, `model_refuses_oversize`, `model_fixed_bytes` and
  `model_random_bytes_never_panic`, in the form of those in `dns.rs`. Pin: `Turn { User, more: false, "ab" }` has the body
  `[1, 0, 2, 0, b'a', b'b']`; `Piece::Text("a")` has `[0, 1, 0, b'a']`; `Thinking` `[1]`; `End { cut_short: true }` `[2, 1]`;
  `Failed("a")` `[3, 1, 0, b'a']`. A role above 2, a piece kind above 3 and more than `MODELS_MAX` models are `BAD_MESSAGE`.
- [ ] **Step 2: Run** `cargo test -p sumi-proto model`. Expected: FAIL.
- [ ] **Step 3: Implement.** The module's documentation states the order of messages, the statuses of decision 3, and that closing cancels.
- [ ] **Step 4: Run** `cargo test -p sumi-proto`. Expected: PASS.
- [ ] **Step 5: Commit** `proto: the model service`.

### Task 3: The frameworks workspace and `sumi-ai`

**Files:**
- Create: `frameworks/Cargo.toml`, `frameworks/Cargo.lock`, `frameworks/ai/{Cargo.toml,README.md,CHANGELOG.md}`,
  `frameworks/ai/src/{lib,error,conversation,service,fake}.rs`, `frameworks/ai/examples/one_question.rs`
- Modify: `xtask/src/main.rs`: a `frameworks_host_tests_command` in the form of `fude_host_tests_command`, with the target folder
  `target/frameworks-host`, called in `host_tests` after `user_std_host_tests`. `HOST_TEST_STEPS` is only what a test compares with; it and
  `the_host_tests_run_fude_too` gain `"frameworks"`

**Interfaces — Consumes:** Task 2. **Produces:**

```rust
pub type Result<T> = std::result::Result<T, Error>;
#[non_exhaustive]
pub enum Error {
    /// This program's view has no model service, or it is not running.
    NoService,
    /// There is no default model.
    NoModel,
    /// The conversation has no turn.
    Empty,
    UnknownModel(String),
    Busy,
    /// The conversation is longer than `Conversation::MAX_BYTES` or has too many turns.
    TooLong,
    /// The model or the way to it failed, in words for the person.
    Failed(String),
    /// The service went away in the middle.
    Gone,
}
pub enum Place { ThisComputer, Another(String) }   // Display: "this computer", "another computer (My Mac)"
pub struct Model { pub name: String, pub place: Place, pub default: bool }
pub use sumi_proto::llm::Role;

pub struct Conversation;                           // Default, Clone
impl Conversation {
    pub const MAX_BYTES: usize;                    // QUESTION_MAX
    pub fn system(&mut self, text: impl Into<String>);
    pub fn user(&mut self, text: impl Into<String>);
    pub fn assistant(&mut self, text: impl Into<String>);
    pub fn turns(&self) -> impl Iterator<Item = (Role, &str)>;
    /// Drops the oldest turns until it fits: how many went. The system text and the last turn stay.
    pub fn shorten(&mut self) -> Result<usize>;
}

pub enum Piece { Text(String), Thinking, End { cut_short: bool } }
/// The pieces of one answer. After `End` or an error it gives `None`. Dropping it cancels.
pub struct Answer;                                 // Iterator<Item = Result<Piece>>

pub trait Models {
    fn list(&self) -> Result<Vec<Model>>;
    fn ask(&self, model: Option<&str>, conversation: &Conversation) -> Result<Answer>;
}
pub struct Service;                                // Models over /svc/llm; on Sumi only
pub mod fake { pub struct Fake; }                  // Models from a script, on every system
impl Fake {
    pub fn new() -> Fake;                          // one model, "fake", on this computer
    pub fn with_models(self, models: Vec<Model>) -> Fake;
    pub fn answers(self, pieces: Vec<Result<Piece>>) -> Fake;   // for the next question not yet scripted
    pub fn asked(&self) -> Vec<Conversation>;
}
```

`frameworks/ai/Cargo.toml` has `name = "sumi-ai"` and:

```toml
[package.metadata.sumi.framework]
name = "AI"
visibility = "private"
stability = "experimental"
layer = "application"
```

- [ ] **Step 1: Write the failing tests:** `shorten_drops_the_oldest_and_keeps_the_ends`,
  `a_last_turn_that_never_fits_is_too_long`, `an_answer_ends_once` (`None` after `End`), `the_fake_records_what_was_asked`,
  `a_long_turn_is_sent_in_parts` (100 000 bytes with `é` across the 32 KiB boundary make four `Turn`s, `more` on the first three, and join
  to the same text), `a_piece_that_is_no_text_is_a_failure`.
- [ ] **Step 2: Run** `cargo test --manifest-path frameworks/Cargo.toml -p sumi-ai`. Expected: FAIL.
- [ ] **Step 3: Implement.** `Service` opens `sumi_proto::llm::PATH` with `sumi_rt::ns` at each call and waits without a limit for a
  piece, since `llmd` has the limit. `NOT_FOUND` and `UNAVAILABLE` on the open are `NoService`; on `Ask` with a name it is `UnknownModel`, and without one
  `NoModel`. The splitting of turns and the reading of pieces are functions without system calls, so that the host tests cover them.
- [ ] **Step 4: Run the tests and the example.** `cargo run --manifest-path frameworks/Cargo.toml -p sumi-ai --example one_question`
  prints a scripted answer. Expected: PASS.
- [ ] **Step 5: Fill in the checklist** of the frameworks design §1 in `README.md`: why a framework, who uses it, layer, dependencies
  (`sumi-proto`, and `sumi-rt` on Sumi), what is outside its scope, and that linking it gives no access to a model. The owner's approval of the assistant
  design (§4.6) is the architectural review that the checklist asks for.
- [ ] **Step 6: Run** `cargo test -p xtask host_tests`. Expected: PASS, and the test checks that `host_tests` calls the new command, not only
  that the list names it.
- [ ] **Step 7: Commit** `frameworks: the workspace, and sumi-ai`.

### Task 4: `llmd`, the library

**Files:** Create `user-std/llmd/{Cargo.toml,src/lib.rs,src/models.rs,src/chat.rs,src/pipe.rs,src/slots.rs}`. Modify `user-std/Cargo.toml`.

**Interfaces — Consumes:** Tasks 1 and 2. **Produces:**

```rust
// models.rs
pub struct Entry { pub name: String, pub address: Url, pub model: String, pub place: String, pub here: bool }
pub struct List { /* entries, bad entries with their reason, the default's name */ }
impl List {
    pub fn parse(text: &str) -> Result<List, String>;            // Err: the whole file is unusable, and why
    pub fn models(&self) -> Vec<sumi_proto::llm::Model>;       // good entries, in the file's order
    pub fn find(&self, name: &str) -> Found<'_>;                 // "" is the default
}
pub enum Found<'a> { Good(&'a Entry), Bad(&'a str), None }

// chat.rs
pub fn request(entry: &Entry, turns: &[(Role, String)]) -> Vec<u8>;
/// Reads the server's event stream: a `Write` for `sumi_http::post`.
pub struct Reader<F: FnMut(Piece) -> bool>;                      // `false` ends it: the write fails
impl<F: FnMut(Piece) -> bool> Reader<F> { pub fn new(give: F) -> Self; pub fn finish(self); }

// pipe.rs, shared by the worker and the loop
pub struct Pipe;                                                 // Default
impl Pipe {
    pub fn put(&self, piece: Piece) -> bool;                     // waits while 64 KiB wait; false once cancelled
    pub fn take(&self) -> Option<Piece>;                         // waiting texts joined, up to PIECE_MAX
    pub fn cancel(&self);
    pub fn cancelled(&self) -> bool;
    /// Keeps how to break the connection. If it was cancelled already, breaks it at once.
    pub fn connected(&self, breaks: Box<dyn FnOnce() + Send>);
    /// How to break it, once: for the thread that does so.
    pub fn take_break(&self) -> Option<Box<dyn FnOnce() + Send>>;
}

// slots.rs
pub struct Slots;
impl Slots {
    pub fn start(&mut self, uid: u32) -> Result<SlotId, Status>; // BUSY: one per uid, four in all
    pub fn end(&mut self, id: SlotId);
}
/// The bytes of questions that are still being sent.
pub struct Waiting;
impl Waiting {
    pub fn add(&mut self, uid: u32, bytes: usize) -> Result<(), Status>;   // BUSY beyond decision 5
    pub fn remove(&mut self, uid: u32, bytes: usize);
}
```

`models.toml` has the keys of the spec: `default`, and per `[model.NAME]` `kind` (`"chat-completions"`), `address`, `model`, `place`,
`plain_http` (optional, false). `here` is true for `localhost` and `127.0.0.0/8`. The request goes to the address with `/chat/completions` added.

- [ ] **Step 1: Write the failing tests for the list.**

```rust
#[test]
fn plain_http_is_for_this_machine_and_the_qemu_host() {
    for good in ["http://127.0.0.1:8081/v1", "http://localhost:8081/v1", "http://10.0.2.2:8081/v1"] {
        assert!(matches!(list(good, true).find("m"), Found::Good(_)), "{good}");
        assert!(matches!(list(good, false).find("m"), Found::Bad(_)), "{good} without plain_http");
    }
    for bad in ["http://10.0.2.3/v1", "http://10.0.2.2.evil.test/v1", "http://127.0.0.1@evil.test/v1", "http://evil.test/v1"] {
        assert!(matches!(list(bad, true).find("m"), Found::Bad(_)), "{bad}");
    }
    assert!(matches!(list("https://evil.test/v1", false).find("m"), Found::Good(_)));
}
```

  Also `one_bad_entry_leaves_the_others`, `a_default_that_is_not_there_is_said`, `an_unknown_key_is_refused` (so that a key someone
  adds for a password is not silently ignored), `names_are_small_letters_digits_and_hyphens`.
- [ ] **Step 2: Write the failing tests for the chat.** `request_is_a_streaming_chat`: parsed back it is
  `{"model":…,"messages":[{"role":"user","content":"hi"}],"stream":true,"max_tokens":8192}`.
  `an_answer_in_any_pieces`: this stream, cut at every byte position in turn, gives `Thinking`, `Text("Zo ")`, `Text("é")`,
  `End { cut_short: false }`:

```text
: keep-alive

data: {"choices":[{"delta":{"reasoning_content":"hm"}}]}

data: {"choices":[{"delta":{"content":"Zo "}}]}

data: {"choices":[{"delta":{"content":"é"},"finish_reason":"stop"}]}

data: [DONE]

```

  `reasoning` is read as `reasoning_content` is. `an_answer_that_is_not_whole_is_cut_short`. `an_error_in_the_stream_is_told`, for `{"error":"no memory"}` and
  `{"error":{"message":"no memory"}}`, cut to `WHY_MAX`. `an_end_without_an_end_is_a_failure`: "the answer ended early".
  `broken_json_is_a_failure`. `a_line_too_long_is_refused` at 256 KiB. `an_endless_answer_stops_at_its_limit`: after `ANSWER_MAX` bytes of
  text, `End { cut_short: true }`, and the write fails. `endless_thinking_stops_at_the_byte_limit`: after 32 MiB, `Failed`.
- [ ] **Step 3: Write the failing tests for the pipe and the slots:** `a_full_pipe_holds_the_worker`, `cancel_frees_a_waiting_worker`,
  `a_cancel_before_the_connection_ends_it`, `thinking_is_kept_once`, `waiting_texts_are_joined_and_cut_between_letters`,
  `one_answer_a_user_and_four_in_all`, `questions_being_sent_are_counted`.
- [ ] **Step 4: Run** `cargo test --manifest-path user-std/Cargo.toml -p llmd --lib`. Expected: FAIL.
- [ ] **Step 5: Implement.** `serde_json = { version = "1", default-features = false, features = ["std"] }`, read as `Value`, no derive.
  Record its version, licence and `cargo tree` in the session.
- [ ] **Step 6: Run the tests.** Expected: PASS.
- [ ] **Step 7: Commit** `modeld: the list of models, chat completions and the limits`.

### Task 5: `llmd`, the service

**Files:**
- Create: `user-std/llmd/src/main.rs`, `src/program.rs`
- Modify: `user/init/src/graphical.rs`, `user-std/appd/src/driver/desktop.rs` (both derive a view),
  `user/conf/services-system.conf`, `user/testconf/login-system.conf`, `user/testconf/desktop-system.conf`,
  `crates/sumi-config/src/session_view.rs`, `crates/sumi-config/src/tests.rs`, `user-std/appd/src/terminal.rs`,
  `xtask/src/user.rs` (`PROGRAMS`, after `dnsd`), `xtask/src/kura.rs` (`Provision::FirstBoot`, `create_image`),
  `docs/hierarchy.md`, `docs/names.md`

**Interfaces — Consumes:** Task 4, `sumi_http::{post, connect}`, `sumi_tls::client_config`. **Produces:** `/svc/llm`; the log line
`llmd: serving /svc/llm`; for each answer `llmd: NAME: QUESTION bytes, ANSWER bytes, SECONDS s, RESULT`, where the result is
`whole`, `cut short`, `cancelled` or `failed`.

```ini
[service llmd]
parent = init
program = /sys/services/llmd
restart = always
ns = /boot /sys /etc /svc/net /svc/dns
publish = /svc/llm
limits = frames:8192 max_priority:16
```

It stands after `dnsd` and before `logind`.

- [ ] **Step 1: Write the failing configuration tests.** `llmd_is_configured`, in the form of `dnsd_is_configured`, also checks that no
  other service keeps `/svc/llm` except `logind` and `privd`, which keep `/svc` whole. Add `/svc/llm` to the expected lists of
  `session_keeps_sys_and_bin` (optional) and `the_desktop_view_is_a_sessions_and_two_nodes_more`. In `appd`:
  `only_a_terminal_gets_the_model`: `VIEW` has it, and the view of an ordinary application does not.
  Also update the tests that pin lists: `shipped_configs_load`, `shipped_two_stages_check` and the loop over `/svc/net` and `/svc/dns` in
  `sumi-config`; `desktop_terminal_view_keeps_the_network` in `appd`; the service names in `xtask/src/user.rs` (`services_live_in_sys` and
  the list near line 2603).
- [ ] **Step 1b: Write the failing test** `a_path_that_is_not_bound_is_left_out` for
  `pub fn bound<'a>(paths: &[&'a str], names_in: impl Fn(&str) -> Vec<String>) -> (Vec<&'a str>, Vec<&'static str>)` in `session_view.rs`: with
  nothing in `/svc`, `DESKTOP_VIEW` and `terminal::VIEW` lose exactly their `OPTIONAL` paths. `keeps` becomes `bound(KEEP, …)`.
- [ ] **Step 2: Run** `cargo test -p sumi-config` and `cargo test --manifest-path user-std/Cargo.toml -p appd --lib`. Expected: FAIL.
- [ ] **Step 3: Change the configurations and the views** (`KEEP`, `DESKTOP_VIEW`, `OPTIONAL`, `terminal::VIEW`). `graphical.rs` and
  `desktop.rs` call `bound` before they derive, with the names in `/svc` of the view they derive from, and log each path left out. Run both again.
  Expected: PASS, `consoles_fit_the_memory` included.
- [ ] **Step 4: Write `program.rs`.** One port loop on `sumi_rt::serve::Server`, as in `dnsd`. For each `Ask`, a thread with a 1 MiB
  stack resolves, connects, does TLS, calls `post` with a `Reader`, and puts pieces in the `Pipe`. After each `put` it queues a
  `PACKET_USER`, as `accountd`'s worker does. The loop answers a waiting `Next` when there is a piece. `/etc/models.toml` is read again when
  its size or time changes, as `dnsd` does with `/etc/hosts`; a missing file is an empty list.
  - A closed connection, `STOP` or a second `Next` while one waits (`INVALID`) cancels with `Pipe::cancel`. The worker
    hands `connected` a closure that shuts down a clone of its `TcpStream`, and asks `cancelled()` after resolving, connecting and TLS.
  - Shutting down waits for `netd`, so the loop never does it: one long-lived helper thread runs what `take_break` gives.
  - The slot is free when the worker has ended, not before. Resolving and connecting have limits of 12 s and 10 s.
  - An answer other than 2xx gives `Failed("My Mac answered 404 Not Found")`. No connection gives
    `Failed("cannot reach My Mac: Connection refused")`. TLS failures use `sumi_tls`'s words.
- [ ] **Step 5: Put the owner's Mac on new run disks.** A run disk is made by `create_image` with `run` set, usually as
  `Provision::FirstBoot`. That variant gains `etc_files: &'a [(String, Vec<u8>)]`, written as a seed's are. `create_image` gives both it and the
  `--seed-accounts` seed `models.toml` with the entry of the spec, only when `run` is set. `normal_seed` stays empty, as its test says. New test
  `only_the_run_disk_names_the_mac`: with `run`, both forms have the file; without it, `--first-boot` and the development image do not.
- [ ] **Step 6: Check for the target.** `cargo check` for `x86_64-unknown-sumi` and `aarch64-unknown-sumi`, as earlier service plans did.
  Then `cargo test -p sumi-config -p xtask`. Expected: PASS.
- [ ] **Step 7: Commit** `modeld: the model service`.

### Task 6: `ask`

**Files:** Create `user-std/tools/src/ask.rs`, `user-std/tools/src/bin/ask.rs`, `user-std/tools/tests/ask.rs`. Modify
`user-std/tools/{Cargo.toml,src/lib.rs,src/specs.rs}`, `xtask/src/user.rs` (`PROGRAMS`, `bin/ask`, `In::All`, as `fetch`).

**Interfaces — Consumes:** Task 3. **Produces:**

```rust
pub struct Options { pub model: Option<String>, pub list: bool, pub words: String }
pub fn parse(args: &sumi_args::Parsed) -> Result<Options, String>;
/// `piped` is standard input when that is no terminal. The exit code.
pub fn run(options: &Options, models: &impl sumi_ai::Models, piped: Option<&mut dyn Read>, stdout: &mut impl Write, said: &mut impl Write) -> u8;
```

| Command | Does |
|---|---|
| `ask WORDS…` | asks the default model |
| `… \| ask WORDS…` | the words, an empty line, then what was piped |
| `… \| ask` | what was piped |
| `ask -m NAME …` | asks that model |
| `ask -l` | lists: `mac  another computer (My Mac)  default` |

Before it sends anything it says on standard error `ask: asking mac on another computer (My Mac)`. For a model that `list` does not have it
says nothing and sends only a stand-in (`?`), to learn `llmd`'s reason. The person's words never leave without that line. Only the answer goes to standard output,
flushed after every piece, with a newline at the end if it has none. Exit codes: 0 the whole answer; 1 a failure, or an answer cut short
(`ask: the answer was cut short`); 2 a bad command line.

- [ ] **Step 1: Write the failing tests** over `sumi_ai::fake::Fake`: `asks_with_words_and_piped_text`, `says_where_before_it_asks`,
  `a_model_not_listed_gives_its_reason`,
  `piped_bytes_become_text`, `a_long_question_is_refused_before_it_is_sent` (`ask: the question is longer than 256 KiB`; `asked()` is empty),
  `a_cut_answer_is_said`, `lists_models`, `nothing_to_ask_is_a_usage_error`,
  `no_model_says_what_to_do` (`ask: there is no default model; an administrator can set one in /etc/models.toml`), and:

```rust
#[test]
fn control_characters_never_reach_the_terminal() {
    let fake = Fake::new().answers(vec![Ok(Piece::Text("a\x1b[2Jb\x07\r\n\tc\u{9b}d".into())), Ok(Piece::End { cut_short: false })]);
    assert_eq!(answer(&fake), "a[2Jb\n\tcd\n");
}
```

- [ ] **Step 2: Run** `cargo test --manifest-path user-std/Cargo.toml -p tools ask`. Expected: FAIL.
- [ ] **Step 3: Implement**, with the specification `ASK` in `specs.rs`. On the Mac the binary says `only_on_sumi("ask")`.
- [ ] **Step 4: Run** the `tools` tests and `cargo test -p xtask`. Expected: PASS.
- [ ] **Step 5: Commit** `ask: a question to a model`.

### Task 7: The guest checks

**Files:** Create `user-std/llmfake/` (in the form of `tlsfake`: a library with host tests and a small program). Modify
`user/testconf/login-system.conf`, `xtask/src/{user,image,net_tools,main}.rs`.

`llmfake` serves `127.0.0.1:8081` in the login image only. What it answers depends on the last user turn:

| Question | Answer |
|---|---|
| `hello` | `Hello from the fake model.` |
| `pieces` | `één, twee, drie`, sent in writes that cut letters in two |
| `echo` and more | the messages it received, one a line, as `role: text` |
| `broken` | half a JSON object, then the end |
| `endless` | the line `more` ten times a second, until the client goes; then it logs `llmfake: client left` |

The login disk's `models.toml` has `fake` (default, with `plain_http = true`), `badcert` (`https://127.0.0.1:8445/v1`, `tlsfake`'s unknown authority) and `plain`
(`http://10.0.2.101/v1` with `plain_http = true`, which is refused). `login_etc_files` gives it, and its tests in `image.rs` (near 3160 to 3219) change with it.

- [ ] **Step 1: Write `llmfake`'s host tests and program**, and `llmfake_is_in_the_login_image_only`. Run them. Expected: PASS.
- [ ] **Step 2: Add the steps** to `net_tools::FUDE`, after `n40`. Each line sends both outputs to its file (`> n41.out 2>&1`), and
  `; echo $? >> n44.out` adds the exit code where one is expected. Two tests change with them: `an_admin_adds_an_authority_and_blocks_it` ends its range at
  `n40.out`, and `fude_net_names_its_files_once` gets the new count.

| Step | Line | Expected in the file |
|---|---|---|
| n41 | `ask hello` | `Hello from the fake model.` |
| n42 | `ask pieces` | `één, twee, drie` |
| n43 | `echo log line \| ask echo` | `user: echo`, an empty line, `log line` |
| n44 | `ask broken` | `the answer ended early`, exit 1 |
| n45 | `ask -m badcert hello` | the certificate message of `fetch`, exit 1; no request reaches the server |
| n46 | `ask -m plain hello` | says that plain `http` is not allowed for that address, exit 1 |
| n47 | `ask endless`; Ctrl+C once `n47.out` has `more` | `llmfake` logs `client left`; only then the next step |
| n48 | `ask hello` | `Hello from the fake model.` |
| n49 | `only net -- ask hello` | `ask: there is no model service here`, exit 1 |

  `Forbid` lines with the tag `llmd` for `fake model`, `log line` and `twee` show that it logs no question or answer.
  In the desktop boot, whose configuration has `llmd` and no `models.toml`: login and Suzuri work, and `ask hello` says that there is no default model.
- [ ] **Step 3: Run the guest checks**, once the owner clears them: the login, desktop and `fude-net` boots on x86 and aarch64, then by hand
  the console and the desktop with `[service llmd]` removed from the configuration, without the model steps. Expected: PASS; without `llmd`
  the login works, Suzuri opens, and `ask hello` says there is no model service. Record commands and results.
- [ ] **Step 4: Commit** `modeld: guest checks against a fake model`.

### Task 8: Documentation, invariants and the real model

**Files:** Create `docs/subsystems/assistant/{README.md,subsystem.toml}` and the pages below. Modify `docs/invariants.md` (new section
"19. Models"), `docs/README.md`, the seven publications' indexes, `docs/subsystems/frameworks/subsystem.toml` and the framework guides that say no
framework exists, the frameworks design (header; §6 already says it) and the Asobi pilot plan (the workspace exists; Asobi is the second framework).

| Reader | Page |
|---|---|
| Users | asking a model with `ask`, and what is sent where |
| Administration | setting up a model; HTTPS; adding the entry to an existing disk |
| Developers | using `sumi-ai`, with the example |
| Internals | `llmd`: the loop, the threads, cancelling |
| Reference | `models.toml`; the protocol of `/svc/llm`; `ask` |
| Contributing, Engineering | changing the protocol; the fake model and the check with the real one |

- [ ] **Step 1: Write the invariants**, each to be read on its own, with where and how it is checked:
  - **AI1.** `llmd` connects only to addresses in `/etc/models.toml`. (Its own rule, not `netd`'s: a program with `/svc/net` can still
    connect anywhere.)
  - **AI2.** Without HTTPS nothing leaves the computer, except to `10.0.2.2` where an administrator allowed it.
  - **AI3.** Of what runs for a user, only console sessions, desktop terminals and what `privd` starts have `/svc/llm`. No other
    desktop app does.
  - **AI4.** No question, answer or server error text is logged.
  - **AI5.** Login and the desktop never wait for `llmd`.
  Also add to the desktop design §8.5, at line 421 and line 846 that Kokoro's runner will replace the launcher (assistant design §4.5).
- [ ] **Step 2: Write the pages** by `docs/AGENTS.md`. Run `cargo xtask docs check` and `cargo xtask docs build`. Expected: both pass.
- [ ] **Step 3: Try the real model, with the owner.** The model server on the Mac must be running; the owner starts it or says to. On a new
  run disk: `ask "why is the sky blue"`, `bootlog | ask "what failed"`, Ctrl+C in the middle, and `ask` with the server stopped. Record the time to
  the first piece and the model's name. This checks what no automated test can: QEMU's way to the Mac.
- [ ] **Step 4: Full suite once**, both architectures, then the closing reviews.
- [ ] **Step 5: Commit** `docs: asking a model`.

## Not in this round

Keys, Kokoro, descriptions of windows, actions, a local model, and `/svc/llm` for other desktop apps. Kokoro's own right to the service
comes with round 2, together with the table of system apps in `appd`.
