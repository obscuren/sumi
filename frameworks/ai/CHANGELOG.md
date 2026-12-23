# Changelog of `sumi-ai`

## 0.1.0 (not released)

The first version, for asking a model:

- `Models`, with `Service` for the models of `/svc/model` and `fake::Fake` for tests.
  `Fake::pieces_read` tells a test how far its answers have been read.
- `Conversation`, which can drop its oldest turns when it gets too long.
- `Answer`, the pieces of an answer as they come. Dropping it cancels the question.
- `Error`, in words for a person.
