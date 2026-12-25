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
- `Stop`, which ends a question from another thread, also while a read waits.
- `Error`, in words for a person.
