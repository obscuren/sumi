# Fude

Fude is Sumi's shell. It reads what you type, starts programs, and limits what
they can reach when you ask it to with `only` and `always`.

An interactive Fude starts by reading the function files in
`/sys/share/fude/functions`, then your own `~/.config/fude/init`. Scripts read
neither. Each function file is named for the program it dresses up. There is
one today, `ls`, from `fude/share/functions/ls`.

`only` and `always` work on programs, so they look past a function that has a
file there and limit the program itself.

## Reading paths

Start with the page for your role. Each says which revision it was checked against.

<!-- sumi:topics:start -->

- users · [Change how ls shows your files](../../users/fude/listing-files.md) (current)
- users · [Add up the columns of a file with awk](../../users/fude/adding-up-columns.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

N12 in [the invariants](../../invariants.md) covers `only`, `always` and shipped
functions. P3 covers jobs, and N2 what a narrowed program is given. T13 covers `awk`, which
is the original one with Sumi's patches ([its SUMI.md](../../../third_party/awk/SUMI.md)).

Approved decisions are in the
[shell design](../../superpowers/specs/2026-12-06-fude-shell-design.md) and the
[`ls` design](../../superpowers/specs/2026-12-22-fude-ls-colours-design.md), with its
[plan](../../superpowers/plans/2026-12-22-fude-ls-colours.md).
