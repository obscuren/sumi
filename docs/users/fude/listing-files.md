---
title: Change how ls shows your files
description: Read the marks and colours of ls, choose your own colours, or turn them off.
audience: users
subsystem: fude
topic: listing-files
status: current
verified_at: "2931d9e5ed6551861f9cd5bfe26cc6ff510f508b"
order: 10
sources:
  - fude/share/functions/
  - fude/src/config.rs
  - fude/src/builtins.rs
  - user-std/tools/src/look.rs
  - user-std/tools/src/bin/ls.rs
---

# Change how ls shows your files

When you type `ls` in a terminal, each name is coloured by what it is and has a
mark after it.

| Mark | Colour | What it is |
| --- | --- | --- |
| `/` | blue | a folder |
| `*` | green | a program you can run |
| `=` | magenta | a service |
| none | none | any other file |

The mark is not part of the name. Leave it out when you type the name.

If you send the list to another command or to a file, it has neither marks nor
colours, so `ls | grep notes` sees the plain names.

![A terminal lists hello in green followed by a star, letters and photos in blue, each followed by a slash, and notes.txt and todo.md with no colour or mark. The service /svc/dns is in magenta followed by an equals sign. The output of ls piped to grep notes is notes.txt, with no colour or mark.](assets/ls.png)

**Figure 1. Marks, colours and a plain list.** This x86_64 test build
lists two folders, a program and two other files, then a service. In the
last command the list goes to `grep`, so the name comes out plain. Your
files will differ.

## See the plain list once

Put `command` in front:

```sh
command ls
```

## Choose your own colours

Set `LS_COLORS` in your Fude settings file, `~/.config/fude/init`. If you don't
have the file yet, make its folder first with `mkdir -p ~/.config/fude`. Then
open the file with `kibi ~/.config/fude/init` and add a line:

```sh
export LS_COLORS='di=33:*.md=36'
```

Now folders are yellow, and files whose names end in `.md` are teal. The
change takes effect in the next shell that you start.

Each part is a kind or an ending, then `=`, then a colour. Separate the parts
with `:`. Kinds you leave out keep their usual colours.

| Write | For |
| --- | --- |
| `di` | folders |
| `ex` | programs |
| `so` | services |
| `fi` | other files |
| `*.md` | other files whose names end in `.md` |

The colours are `31` red, `32` green, `33` yellow, `34` blue, `35` magenta and
`36` teal. Put `01;` in front for a bold one, as in `01;31`.

## Turn it off

To keep the marks but lose the colours, add this to `~/.config/fude/init`:

```sh
export NO_COLOR=1
```

Other commands that use colour may follow `NO_COLOR` too.

To lose both, add this instead:

```sh
unset -f ls
```

To get them back, remove the line and start a new shell.

## Write your own ls

What you type as `ls` is a small function that adds options to the real command.
You can read it with `cat /sys/share/fude/functions/ls`. To replace it, define
your own in `~/.config/fude/init`. This one always gives the long list:

```sh
ls() {
    if [ -t 1 ]; then
        command ls -l --color=auto -F "$@"
    else
        command ls "$@"
    fi
}
```

Keep the `[ -t 1 ]` check. It is what keeps marks out of files and other
commands.

Scripts don't read this file, so `ls` in a script is always plain. So is `ls`
after `only`, which starts the real command and not your function.
