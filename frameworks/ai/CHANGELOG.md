# Changelog of `sumi-ai`

## 0.1.0 (not released)

The first version, for asking a model:

- `Models`, with `Service` for the models of `/svc/llm` and `fake::Fake` for tests.
  `Fake::pieces_read` tells a test how far its answers have been read.
- `Listing`: the models, and why other entries of the administrator's list cannot be asked.
- `To`: a question goes to the default, to a name, or to a model at the place that the person was
  told. If that has changed it goes nowhere, also if another server stands behind the same words. For
  that a `Model` has a part that is not public. Tests make one with `Model::new`, and one with the
  same words and another server with `fake::another_server`.
- `Conversation`, which can drop its oldest turns when it gets too long.
- `Answer`, the pieces of an answer as they come. Dropping it cancels the question.
- `Context` and `Seen`: windows as text that goes along with a question, at most 64 KiB, and
  `RULES`, with which a model reads it. New dependency: `sumi-exchange`.
- `Context::named`, which gives the things in the windows short names, `Names`, and
  `RULES_WITH_NAMES`, which tells the model about them. `Context::of` and `RULES` are as before.
- `Reader` and `read`, which find these names, code and lists in an answer: a `Reply` with `Span`s and
  `Target`s.
- `with_input` and `RULES_FOR_INPUT`, for a text from a pipe or a file, and `visible`, which leaves out of a text
  what a person cannot see.
- `Conversation::user` and `assistant` write the `<` of signs that a server can read as its own as `\u{3c}`.
  With tools offered, these signs and those in tool results use `‹`. This makes a model less likely to
  write a tool call when quoting text. `Looking` restores the `<` in the answer and refuses calls whose
  name and argument values appear together in a tool call quoted in a result for this question.
- `Code`, in the lines around a text from outside and before the words of the person, so that no text can hold
  such a line. `Code::draw` with `random`, `Hiding`, which takes it out of an answer, and `Rules`, which
  `RULES` and the others are now: `Rules::with` writes the code into them.
- `Context::question` puts the line `From the user` with the code before the words also if no window goes
  along. With `RULES` nothing is the person's without it.
- `Stop`, which ends a question from another thread, also while a read waits.
- `Error`, in words for a person.
- `Tools`: what a model can call, with `rules` and `list`, the words for the model as they were tried with
  a real one. `Request::read` reads a call and says what is wrong with it. `Piece` has `Call` and `BrokenCall`,
  and a `Model` tells with `tools` whether it can call any, and with `called` what it is called.
- `Conversation::offer`, `calls`, `result` and `entries`. `turns` is as before and leaves calls and results
  out. The `Debug` of a `Conversation` tells no text any more.
- `Service` asks for the details of the models with their list. Without that request in the service no
  model has tools.
- `NAME`, `itself` and `About`, what the assistant says that it is, and `now`, the time as a sentence.
- New dependencies: `serde_json`, as `llmd` has it, and its part `serde_core`.
- `Looking`, which lets a model look things up until it answers, with `Next`, `Outcome` and `Ended`. It asks at most
  eight times. `list` writes the open windows for it, from `Listed`. It takes the `Code`: no app gets
  it, and `found_code` tells whether the model repeated it. `has_call` tells whether an answer has a call, also
  one written as text, so that what stands before it is not taken for the answer.
- `look`, which writes what is in a window for the model, and `why`, for a window that cannot be read.
- `Names::begin`, `name`, `target` and `could_hold`, for names that are given one by one, and `Target::window` and `is_window`. The
  `Debug` of `Names` now only tells how many there are.
- `Tables`, which makes the question for an app from a `find` of the model, and writes the answer for it. `look` says
  what the cells of each column are worth.
- `unfounded`, the numbers in an answer that the model has from nowhere, and `unfounded_in_part` for an
  answer that ended early.
- `Kept` and `KeptRows` hold complete groups and rows requested with `keep`. A later `find` can search them.
- `Tools::SAVE`, `SaveRequest`, `offer` and `Offer` let the user preview a CSV file made from kept rows.
  The application asks before writing the bytes. `SAID_NO` tells the model when the user declined.
