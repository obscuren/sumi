# Colours and marks for `ls` in Fude (design)

Written 2026-12-22, on main at cecb03fc. Status: approved by the owner on 2026-12-22, and built
on the branch `claude/fude-ls-colours`. **[decided]** is the owner's. **[proposed]** was mine, and the owner's approval covers it.

## 1. Intent

Listings in Fude should show at a glance what each name is, as in fish: directories, programs,
pipes and so on. How that looks belongs to the person using the shell.

- **`ls` itself stays bare.** Without options it prints no colours and no marks. [decided]
- **Fude ships a wrapper, as fish does,** that turns on both colours and marks and that anyone can
  replace. [decided]
- **The wrapper is a system function file.** [decided]

**Not included:** wrappers for other tools (`grep` is the likely next one), icons, a separate
settings format, named pipes and symlinks themselves (later, with the POSIX work).

**It has failed if** a script or a pipe ever gets colours or marks it did not ask for, or if a
command that works today stops working.

## 2. Approaches considered

| Approach | Trade-off |
| --- | --- |
| **System function file** (picked) | Readable and copyable; later wrappers go in the same folder. Needs a loader in Fude and a fix to `only` and `always`. |
| Built into Fude | Same behaviour without a file, but nobody can read it, and changing it means rebuilding Fude. Needs the same fix. |
| Only in the user's init file | No loader, but new accounts get plain `ls`, later improvements reach nobody, and `only` still refuses it. |

## 3. What the user sees

```
$ ls                       on a terminal, through the wrapper; names coloured too
build.sh*  docs/  notes.txt
$ ls | cat                 plain
build.sh
docs
notes.txt
$ command ls               bare, even on a terminal
build.sh  docs  notes.txt
```

To change it, define `ls` in `~/.config/fude/init`. To remove it, put `unset -f ls` there.

## 4. `ls`

Two new options, both off unless given:

- **`--color=WHEN`**: `auto`, `always` or `never`. `auto` colours only when standard output is a
  terminal and `NO_COLOR` is unset or empty. WHEN is required, since the argument parser has no
  optional values. [proposed]
- **`-F`** adds a mark after the name, wherever the output goes, as other systems' `ls` does.

| Kind | Mark | Default colour (SGR) | On Sumi today |
| --- | --- | --- | --- |
| Directory | `/` | bold blue (`01;34`) | yes |
| Program (a file with any `x` bit) | `*` | bold green (`01;32`) | yes |
| Service or socket | `=` | bold magenta (`01;35`) | yes (services) |
| Symlink | `@` | bold teal (`01;36`) | not yet |
| Named pipe | `\|` | yellow (`33`) | not yet |
| Other file | none | none | yes |

- The defaults use the terminal's 16 colours, so they follow the Sumi theme. [proposed]
- **`LS_COLORS`** changes them, in the usual format: `di`, `ex`, `so`, `ln`, `pi`, `fi` and
  `*.ext`. Keys it leaves out keep their defaults, unknown keys are ignored, and
  only names that are no folder, program, service, link or pipe are matched by extension
  (`*.ext` wins over `fi`). A value may hold only digits and `;`, so the variable cannot send other
  escape codes to the terminal; any other value is ignored. [proposed]
- Columns line up by what is visible: marks count, colour codes do not. `-l` colours and marks
  only the name.
- `ls` looks up each name's metadata only when `-l`, `-F` or active colouring needs it. Bare `ls`
  makes no extra requests. A name whose lookup fails is printed plain, without an error.
  A name given to `ls` is still followed if it is a link, and still not found if its target is gone.
- Colour code goes in a shared module of `tools`, for later tools to use.

## 5. The wrapper

`/sys/share/fude/functions/ls`, with a comment saying how to replace it:

```sh
ls() {
    if [ -t 1 ]; then
        command ls --color=auto -F "$@"
    else
        command ls "$@"
    fi
}
```

The check matters: `-F` alone would put marks into pipes. fish makes the same check.

**Loading.** An interactive Fude reads the files in `/sys/share/fude/functions/`, in name order,
before the user's init file, so init always wins. Scripts and `fude -c` read none. Folders in
it and names that start with a dot or a hyphen are skipped. A missing folder is fine. A file with an
error is reported and the shell still starts. `$FUDE_FUNCTIONS` names another folder, for tests.
[proposed]

## 6. `only` and `always`

Both refuse shell functions, because they narrow programs and a function would run with the
shell's whole view. Unchanged, the wrapper would break `only project -- ls` and `always ls = …`.

**The rule [proposed]:** for a name that has a file in the system functions folder, `only` and
`always` skip any function or alias of that name and act on the program.

- `only project -- ls` runs the bare program, narrowed, as it does today.
- `always ls = …` is accepted. It also applies when `ls` is typed, because the wrapper starts the
  program through the same launcher.
- This holds when the user has replaced the wrapper too. Otherwise customising `ls` would break
  `only ls`. The cost is that their version is not used under `only`.
- Every other function and alias is refused as before.

The function must be skipped both in the check and when the command is run: `only` runs its command
as shell text, which would otherwise find the function again. It goes through the builtin `command`,
and is refused if the user has a function or alias of that name, or has turned the builtin off.

## 7. Checks

Already tried on a host build of Fude at cecb03fc, with a wrapper that passed only `-F`: plain
through a pipe, marks on a terminal, `unset -f` restores the program, exit status is passed on, and
a variable set before `command` reaches the program.

To test:

- **`ls`:** bare output unchanged byte for byte; each kind's mark and colour; `auto` with and
  without a terminal; `NO_COLOR`; `LS_COLORS`, bad values included; column alignment; `-l`; a
  failed lookup.
- **Fude:** load order, replacement and removal in init, no loading for scripts, a broken file.
- **Narrowing:** `only` and `always` with the shipped wrapper, a replaced one and an alias; other
  functions still refused; the program really is narrowed.
- **On Sumi:** the wrapper on a console and in Suzuri, in a pipe, Ctrl+C and Ctrl+Z during a long
  listing, and `ls &`, which now starts a Fude of its own because `ls` is a function.
- **Cost:** the time to list a large directory with and without colour. No target yet.

The change touches permissions (`only`, `always`), so it needs the Full review tier.

**Documentation:** `ls --help` and its completion, the narrowing entries in `docs/invariants.md`,
and a short user page on changing how `ls` looks.

## 8. Left to the builder

Module and function names, how Fude marks shipped names internally, how tests are split, and where
the user page sits in the documentation's structure.
