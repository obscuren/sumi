# AI (`sumi-ai`)

Asking a language model, for Sumi's own programs. A program sends a conversation and gets the
answer in pieces. The administrator decides which models there are. The program names one, or takes
the default, and never sees an address.

Private, Experimental, application layer. The interface can change in any version. See the
[changelog](CHANGELOG.md).

## Getting started

Run the example. It uses a scripted model, so it works on any system:

```sh
cargo run --manifest-path frameworks/Cargo.toml -p sumi-ai --example one_question
```

For a program in `user-std`, add the dependency:

```toml
sumi-ai = { path = "../../frameworks/ai" }
```

(The line `workspace = ".."` in this crate's `Cargo.toml` is what makes that work. Every framework needs
it. `frameworks/Cargo.toml` says why.)

Then ask:

```rust
use sumi_ai::{Conversation, Models, Piece};

fn ask(models: &impl Models, question: &str) -> sumi_ai::Result<()> {
    let mut conversation = Conversation::default();
    conversation.user(question);
    for piece in models.ask(None, &conversation)? {
        match piece? {
            Piece::Text(text) => print!("{text}"),
            Piece::End { cut_short } => println!("{}", if cut_short { " [cut short]" } else { "" }),
            // `Thinking`, and kinds that a later version adds.
            _ => {}
        }
    }
    Ok(())
}
```

In the program, `models` is `&sumi_ai::Service`. In its tests it is a `sumi_ai::fake::Fake`:

```rust
use sumi_ai::fake::Fake;
use sumi_ai::{Conversation, Error, Models, Piece};

let models = Fake::new()
    .answers(vec![Ok(Piece::Text("Hello.".into())), Ok(Piece::End { cut_short: false })])
    .answers(vec![Err(Error::Busy)]);
let mut conversation = Conversation::default();
conversation.user("Say hello.");
assert_eq!(models.ask(None, &conversation).unwrap().count(), 2);
assert_eq!(models.ask(None, &conversation).unwrap_err(), Error::Busy);
assert_eq!(models.asked().len(), 2);
```

Things to know:

- **A question can leave this computer.** `Models::list` says where each model runs. Tell the
  person before you ask.
- **The text comes from a model.** Treat it as input from outside. A terminal program must take out
  the control characters.
- **Drop the `Answer` to cancel.** That closes the connection.
- **Reading waits**, for minutes if the model thinks that long. A program with a window reads on
  another thread. An `Answer` can be sent to one. While a read waits, another thread cannot end it yet. A
  way to do that has to come before the first program with a Stop button. A command needs none:
  Ctrl+C ends the program, and that closes the connection.
- **One answer at a time.** `Error::Busy` can come from the program's own earlier question: its
  `Answer` is still held, or was dropped a moment ago and the service is not done with it. `Fake` allows two at once.
- **Nothing is remembered.** The whole conversation goes with every question. `shorten` drops the
  oldest turns when it gets too long and says how many went, so that you can tell the person.

## How it works

| Module | Has |
| --- | --- |
| `lib.rs` | `Models`, `Model`, `Place`, `Answer`, `Piece`, and the checks before a question is sent |
| `conversation.rs` | The turns, their limits, `shorten` |
| `service.rs` | `Service`: the client of `/svc/model` |
| `fake.rs` | `Fake`: answers from a script |
| `error.rs` | `Error`, in words for a person |

`Service` makes a new connection for each call. A question is sent as turns, a long one in parts, and
then the name of the model. After that every step of the `Answer` asks the service for one piece, so
a slow program holds back the model and nothing piles up. The messages and their order are in
`crates/sumi-proto/src/model.rs`.

Only opening the connection, one call on it and closing it need Sumi. They are in the `platform` module
of `service.rs`. The rest is the same on every system, and the host tests cover it:

```sh
cargo test --manifest-path frameworks/Cargo.toml -p sumi-ai
```

Not covered by them: the system calls in `platform`. They are tried in a guest once the service exists.

## Admission checklist

From the [frameworks design](../../docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md) §1.

- **Why a framework.** More than one program asks a model, and each needs the same connection,
  limits, errors and stand-in for tests. There is no older framework that could own it: this is the
  first. No other crate has these types. `Role` and the limits are `sumi-proto`'s own.
- **Outside its scope.** The connection to a model's server, the list of models, and who may ask:
  `modeld`. How a conversation looks: Kami. Memory, searching in documents, and agents that work on
  their own: nobody, until something needs them. Describing what is on the screen, and actions that a
  person approves, come in later rounds of the
  [assistant design](../../docs/superpowers/specs/2026-12-23-assistant-design.md) §4.6.
- **Who uses it.** The command `ask` (`user-std/tools`). Kokoro, the assistant, is planned.
- **Layer.** Application.
- **Dependencies.** `sumi-abi` and `sumi-proto`, and on Sumi `sumi-rt`. None is a framework or depends on
  one. There are no optional features and no exceptions to the rules.
- **Visibility and stability.** Private, Experimental. It becomes public when an app outside Sumi's own
  needs it, after a new review.
- **Capabilities.** `Service` needs `/svc/model` in the program's view. Without it every call is
  `Error::NoService`, and the program can go on. `Conversation` and `Fake` need nothing.
- **Authority.** Linking this crate gives no access to a model, and neither does its metadata. What
  starts the program decides, by what it puts in the view. The crate asks for nothing more.
- **Targets.** aarch64 and x86_64 Sumi. On another system it builds, and `Service` has no models.
- **Architectural review.** The owner's approval of the assistant design (§4.6) on 23 December 2026.
