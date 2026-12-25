---
title: The Trash on the disk
description: The folder and the record that each thing in the Trash has, the order in which they come and go, and what counts as a good record.
audience: reference
subsystem: files
topic: trash-format
order: 50
sources:
  - user-std/sumi-files/src/work.rs
  - user-std/sumi-files/src/work/trash.rs
  - user-std/sumi-files/src/work/trash/
  - user-std/sumi-files/src/work/remove.rs
  - user-std/sumi-files/src/place.rs
  - docs/superpowers/specs/2026-12-23-files-app-design.md
status: current
verified_at: "176f97e5d36fa6fa13f7e9de0549053630f63bf9"
---

# The Trash on the disk

The Trash is the folder `.trash` in the home of a user. What is deleted goes there and can come
back. This page describes version 1 of what is in it. The crate `sumi-files` writes and reads it,
in `work/trash.rs`. [Changing files](../../internals/files/changing-files.md) says how it is used
when something is moved, replaced or undone.

## What is there

A file `/home/me/notes/to do.txt` that was deleted looks like this:

```text
/home/me/.trash/
    5d0c2f19a7e3b846/
        to do.txt
    5d0c2f19a7e3b846.from
```

| Name | What it is |
| --- | --- |
| `.trash` | A folder with mode 0700. It is made when the first thing goes there. |
| `N` | A folder with mode 0700 and exactly one thing in it, under its own name. That is the *item*: a file, a folder with all that is in it, or a link. |
| `N.from` | A small file, the *record*. It says where the item was, and when it went. |

`N` is a number of 64 bits, written with the digits `0` to `9` and `a` to `f`, without zeros in
front. A name that is written in any other way, such as `0a` or `A`, is no number. Files does not
show it and does not touch it.

**No number is used twice.** Each comes from the system's random source. If there is an `N` or an
`N.from` already, another number is drawn, at most 100 times. Two things with one name never meet,
as each has a folder of its own.

## The record

A record is a text in UTF-8 with three lines. Each ends with a line feed, also the last one.

```text
sumi-trash 1
1798156800000000000
/home/me/notes/to do.txt
```

| Line | Rule |
| --- | --- |
| 1 | `sumi-trash 1`. The number is the version of the format. |
| 2 | When the item went to the Trash, in nanoseconds since the beginning of 1970 in UTC. At most 20 digits, without zeros in front. `0` if the machine did not know the date. |
| 3 | The path where the item was. Three characters are written as two: the backslash as `\\`, a line feed as `\n`, a carriage return as `\r`. Every other character is written as it is. |

A machine without a date counts from 1970 when it starts. So a time before 1971 is written as `0`.

The longest record has 2,083 bytes: 13 for the first line, 21 for the second, and two for each of
the 1,024 bytes that a path can have, with one line feed. Nobody reads more than that. A longer file
is not a good record.

### A good record

A record is good as a whole or not at all. It is good if all of this is so:

- it has the three lines above and nothing else, written just like that;
- the path is absolute and has no `.`, no `..`, no empty part and no slash at its end;
- the last name of the path is the name of the item;
- the path is not [protected](#protected-places).

If the record is missing or not good, the item is shown all the same, "from an unknown place" and
without a time. A damaged record costs a path and no file.

There is no checksum. If one letter of the path changes and it is still a good path, nobody can see
that. Then the item goes back to that other place if there is such a folder, and else to the home.

## The order of the steps

| In: `Trash` | Out: put back, undo, delete |
| --- | --- |
| 1. Make the folder `N`. It fails if there is one | 1. The item goes to its place, or is removed |
| 2. Write `N.from`. It fails if there is one. Then the empty `N` is removed, and it begins again with another number | 2. Remove the folder `N`, if nothing else is in it |
| 3. Give the item the name `N/NAME` in one step | 3. If `N` is gone, remove `N.from`, if it is a record |
| 4. Look whether that is the item, and whether the record is still there | |

If this stops after any step, by the end of the program or a loss of power, one of these is left:

| What is there | What it means |
| --- | --- |
| `N` without an item, with or without `N.from` | Nothing is in the Trash. It is not shown. |
| `N.from` alone | The same. |
| `N` with an item, without `N.from` | The item is shown, from an unknown place. |

An old record never stands beside another item: a number that has a record is not free. What is
left goes when the Trash is emptied: after a request that deletes things there for good, if no item
is left, each record goes, and before it the empty `N` of the same number. If another program is
putting something in at that moment, its folder can go. Then that program takes another number.

### What is not from Files

A person, or another program, can put something into `.trash` by hand.

| What | What Files does with it |
| --- | --- |
| A name that is no number, with or without `.from` | It is not shown, and it stays |
| `N` that is a file or a link, or that shows another volume | The same. **Nothing goes through a link**: what it leads to was never put into the Trash |
| `N.from` that cannot be read as a record | It stays, even when the Trash is emptied. So a record of Files that was damaged stays too |
| An empty `N` without a record | It stays. A machine that stopped after step 1 can leave one |
| Something in a folder `N`, as a second thing or without a record | It is shown as an item, and can be put back and deleted like one. The record stays until the last thing in `N` is gone |

## When there is a Trash

The Trash can be used if `.trash`

- is a folder, and not a link to one;
- is on the same volume as the home;
- has the mode 0700, and this user can read its names. So it belongs to this user.

Else there is no Trash. `trash::state` says why, so that an app can tell the person:

| `State` | What is there | What the person can do |
| --- | --- | --- |
| `Ready` | A Trash that can be used | |
| `NotYet` | Nothing. The Trash is made when the first thing goes there | |
| `HomeClosed` | Nothing, and this user may make nothing in the home. Or the home's mode lets nobody look for it | Give the home its mode back |
| `NoFolder` | A file or a link | Give it another name |
| `WrongMode` | A folder with another mode than 0700 | Look at what is in it. Then `chmod 700 ~/.trash`. If it is one's own, that helps, and all that was in the Trash is there again. If it is refused, it is somebody else's: ask an administrator |
| `Closed` | Something that this user may not open. It is this user's own, with a mode such as 0000, or somebody else's | Try `chmod 700 ~/.trash`. If it is one's own, that helps, and all that was in the Trash is there again. If it is refused, it is somebody else's: ask an administrator |
| `NotInHome` | A folder on another volume, or the service of the home says nothing about the home | Take the other volume away from there |

If a service gives no answer, `state` fails.

`Closed` cannot say whose it is. A file service of Sumi tells the owner and the mode of a folder
only to somebody who may open it, and the folder above has only the names and the kinds. But the
owner can always set another mode, whatever the old one is, and nobody else can. So `chmod` with a
number finds it out: it sets the mode without looking at the old one. A mode such as `u+rwx` does
not work here, as `chmod` has to look first.

**Files repairs nothing by itself.** While the mode was open, somebody else can have put something
in, or taken something out. A silent repair would hide that. And a mode that somebody set may be
meant so.

Without a usable Trash

- `Request::Trash` leaves the item with `NotPossible`, or with `NotAllowed` for `Closed` and
  `HomeClosed`;
- a clash does not offer "replace", and a move from the home to another volume leaves the source;
- `trash::list` fails, so nobody takes it for an empty Trash.

`trash::can_hold` says whether an item can go there: the state is `Ready` or `NotYet`, and the item
is on the volume of the home and not protected. If the state is good and the answer is still no, it
is because of the item. What cannot go there stays where it is. **It is never deleted instead.**

### Protected places

| Call | True for | What it is asked about |
| --- | --- | --- |
| `protects_item` | The home, each folder that holds it, `.trash` in it and all below | What is to be renamed, moved, deleted or put into the Trash |
| `protects_target` | `.trash` in the home and all below | Where something is to go |

A request that would change such a place is refused with `Protected`. The home itself is a good
place for something new. To copy something out of the Trash is allowed, as it changes nothing there.

## Reading it

`trash::list` gives one entry for each item, in no order. If there is no `.trash`, it gives none.

| Field of `Trashed` | Meaning |
| --- | --- |
| `key` | A number for a table. It is another one each time. |
| `id` | The number `N` |
| `name`, `kind`, `meta` | Those of the item. If its service says nothing about it, `kind` is `Other` and all of `meta` is zero. Then it cannot be put back or deleted. |
| `from` | The path in a good record |
| `when_ns` | The time in a good record. `None` for `0`. |

`list` gives a `Listed`: the `items`, and in `unread` how many folders `N` could not be read,
because they are closed or damaged. Perhaps something is in them, so an app says that when it is not
0. The others are listed all the same.

If a service gives no answer once, the whole call fails at once, as every next question would wait
too. `cancel` is looked at before each item. Then the call fails with `Cancelled`.

A request names an item as `InTrash`: its number and its identity. If something else has the number
by then, nothing happens to it.

## Limits

| Limit | Value |
| --- | --- |
| Age and size | None. Nothing in the Trash goes by itself. |
| Volumes | Only that of the home has a Trash. |
| Path | An item keeps all that is in it, whatever the paths are. `/home/me/.trash/N/` is longer than most old paths, so a file deep in a folder can have a path of more than 1,024 bytes there. It cannot be opened or deleted there, and then the folder stays, with the reason `TooLong`. But the folder can be put back as a whole. |
| Questions to the service | Four for each item in `trash::list` |

The tests are in `user-std/sumi-files/src/work/tests/trash.rs`, and those about what is not from
Files in `strange.rs` beside it. The one for this page is `the_format_is_as_the_page_says`.
