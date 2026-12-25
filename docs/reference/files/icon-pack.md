---
title: The icon pack
description: The file that holds the icons of an app, the list it is made from, and what is refused.
audience: reference
subsystem: files
topic: icon-pack
order: 40
sources:
  - user-std/sumi-icons/
  - xtask/src/icons.rs
  - xtask/src/icons/
  - resources/icons/files.list
status: current
verified_at: "0000000000000000000000000000000000000000"
---

# The icon pack

An icon pack is one file with all icons of an app, each at 16, 32 and 48 logical pixels and
for a display of scale 1 and of scale 2. The build makes it on the Mac from PNG files. The app
only reads it: nothing on Sumi decodes PNG or makes an icon smaller.

The crate `sumi-icons` in `user-std` reads and writes the format. It is internal to Sumi, and
the format may change with any build, as the pack and the app that reads it are built together.
This page describes version 1.

## The list

`xtask::icons::pack(root, list)` makes a pack from a list, such as `resources/icons/files.list`
for Files. Each line has one of these forms:

```text
NAME FILE
NAME FILE16 FILE32 FILE48
```

| Element | Rule |
| --- | --- |
| `NAME` | What the app asks for: 1 to 32 of `a` to `z`, `0` to `9` and `-`. Once in a list. |
| `FILE` | One picture for all sizes. The path starts at `root` and has no spaces. |
| `FILE16 FILE32 FILE48` | One picture for each size, for an icon that needs other proportions when it is small. |

Empty lines and lines that start with `#` say nothing. A comment needs a line of its own: after
an entry, its words are taken for files. The order of the lines does not change the pack: the
same names and pictures give the same bytes.

A picture is a square PNG with 8 bits each of red, green, blue and alpha, not interlaced. It has
at least twice as many pixels on each side as the largest size it is for (96 if it is for all),
and at most 2048. The build stops at any other picture, at one with a colour profile (`iCCP`,
`cICP`, `gAMA` or `cHRM`), and at one whose checksums do not match. The message names the file or
the line of the list.

Each pixel in the pack is the average of the area of the picture that it covers. Colours count
as much as their alpha, so a transparent area gives no colour to the edge beside it.

### The badge of a link

The icon `link` in Files' list is a badge. All of it is transparent but its lower left corner:
9 of 16, 13 of 32 and 18 of 48 pixels. It is drawn over the icon of what the link leads to, at
the same size and place.

## The file

All numbers are little-endian and without a sign.

| Offset | Bytes | Meaning |
| --- | --- | --- |
| 0 | 8 | `SumiIco1` in ASCII. The last character is the version. |
| 8 | 4 | CRC-32, as in zlib and PNG, of all bytes from offset 12 to the end |
| 12 | 4 | Number of entries |
| 16 | 44 for each entry | The table |
| after the table | | Pixels |

An entry stands for one icon at one size and scale.

| Offset in the entry | Bytes | Meaning |
| --- | --- | --- |
| 0 | 32 | Name, filled up with zeros |
| 32 | 1 | Size in logical pixels: 16, 32 or 48 |
| 33 | 1 | Scale: 1 or 2 |
| 34 | 2 | Zero |
| 36 | 4 | Where its pixels start, from the start of the file |
| 40 | 4 | Length of its pixels in bytes |

The entries are in the order of their first 34 bytes, and no two have the same. Several may name
the same pixels: an icon with one picture has the same pixels at 16 for scale 2 and at 32 for
scale 1, and they are kept once.

### Pixels

An icon has size times scale pixels on each side. They follow each other row by row from the top
left. Each has red, green, blue and alpha, with the colours already multiplied by alpha.

They are written as the chunks of the [QOI format](https://qoiformat.org), version 1.0, without
its header and its end mark. No colour is lost.

## Reading

| Call | Result |
| --- | --- |
| `Pack::read(file)` | Checks the whole file once. Copies nothing. The file may start at any address, so `include_bytes!` can supply it. |
| `Pack::get(name, size, scale)` | The pixels of that icon, or `None` if the pack does not have it |
| `Pixels::edge()` | Pixels on each side: size times scale |
| `Pixels::colors()` | All pixels, one by one, as `0xAARRGGBB`. This is what `sumi_gfx::Image` takes with `Format::Alpha`. |

`Pack::read` refuses a file with one of these:

| Error | Meaning |
| --- | --- |
| `Bad::Format` | No icon pack, or another version |
| `Bad::Changed` | The checksum does not match: the file was cut or changed |
| `Bad::Table` | An entry breaks a rule above, or names bytes that are not after the table and in the file |

The checksum finds accidents. It does not protect against someone who changes the file on
purpose and corrects it. Such a file can show wrong pictures, but reading stays within the file,
and `colors()` gives exactly the pixels of the size asked for. Where the bytes of an icon end too
early, the rest of it is transparent.

## Limits

| Limit | Value |
| --- | --- |
| Pack of Files | Less than 2 MiB, checked by a test. Its 28 icons take 648,935 bytes. |
| Names, sizes and scales | As above. An icon of another size is not in the format. |
| Pack | Less than 4 GiB |

The tests are in `user-std/sumi-icons/src/tests.rs` and `xtask/src/icons/tests.rs`.
