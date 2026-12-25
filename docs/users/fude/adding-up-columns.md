---
title: Add up the columns of a file with awk
description: Get totals from a list with awk, and know what awk cannot do on Sumi yet.
audience: users
subsystem: fude
topic: adding-up-columns
status: current
verified_at: "ccd68598e8bd92d585889a5ed9cf27c287a12423"
order: 20
sources:
  - third_party/awk/
  - xtask/src/awk.rs
  - xtask/src/awk/
  - user/testprogs/files/awk.sh
---

# Add up the columns of a file with awk

`awk` reads a file line by line and splits each line into columns. Use it in a
terminal to add up, count or pick out columns. It never changes the file it
reads. It has run in Sumi on ARM processors (aarch64), but not yet on Intel and
AMD ones (x86_64).

## Get the total of each customer

Say `orders.txt` has a customer and an amount on each line, with a tab between
them:

```text
Bakker	12.50
de Vries	100
Bakker	7.25
```

Type:

```sh
awk -F'\t' '{ sum[$1] += $2 } END { for (c in sum) printf "%s %.2f\n", c, sum[c] }' orders.txt | sort
```

You see one line for each customer:

```text
Bakker 19.75
de Vries 100.00
```

- `-F'\t'` says that a tab is between the columns. Without it, every space
  starts a new column too, and `de Vries` would be two.
- `$1` is the first column and `$2` the second.
- What is after `END` happens once, after the last line.
- `sort` puts the customers in order. `awk` gives them in no order of its own.

To keep the result, add `> totals.txt` at the end. **This replaces a
`totals.txt` that is already there.**

## Add up a file from a spreadsheet

A spreadsheet can save a table as CSV, with commas between the columns. Use
`--csv`, which also understands a comma inside quotes. This adds up the third
column and leaves out the first line, which has the names of the columns:

```sh
awk --csv 'NR > 1 { total += $3 } END { print total }' orders.csv
```

If your file has semicolons, use `-F';'` in place of `--csv`.

Amounts need a point, as in `12.50`, whatever your language is. `awk` reads
`12,50` as 12. If your file has decimal commas, change them first:

```sh
awk -F';' '{ sub(",", ".", $3); total += $3 } END { print total }' orders.csv
```

## What does not work yet

`awk` cannot start other programs on Sumi. A program with `system("date")`,
`"date" | getline` or `print | "sort"` stops with this message:

```text
awk: cannot run "sort": awk cannot start other programs on Sumi yet
 input record number 1, file orders.txt
 source line number 1
```

The second line is there only if `awk` had read a row by then. It says which row
of which file. The last line says where in your `awk` program it stopped.

What it printed before that is not lost. Put the other program after `awk` in
the shell, as `| sort` in the first example.

The programs in one desktop terminal share 16 MB of memory. `awk` reads row by
row, so a file may be much larger than that, but a program that keeps every row
runs out.

Pressing Tab after `awk -` offers no options yet.

## If something goes wrong

- `can't open file orders.txt`: the file is not in this folder. Look with `ls`.
- `syntax error`: often a quote or a `}` is missing. The program goes between
  two `'` marks.
- Nothing happens: you gave no file, so `awk` waits for you to type. Press
  Ctrl+C.
