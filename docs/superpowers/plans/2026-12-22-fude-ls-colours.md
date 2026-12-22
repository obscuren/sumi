# Colours and marks for `ls` in Fude: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `ls` can show colours and marks when asked, and Fude ships a replaceable wrapper that asks for them on a terminal.

**Architecture:** `ls` gains `--color=WHEN` and `-F`, built on a new module of the `tools` library. Fude reads shell functions from a system folder before the user's init file. `only` and `always` skip a function or alias whose name has a file in that folder, and act on the program.

**Tech Stack:** Rust; `sumi-args` for options; brush (vendored) as Fude's shell core; `xtask` for the system image and guest boots.

**Spec:** `docs/superpowers/specs/2026-12-22-fude-ls-colours-design.md`

## Global Constraints

- `ls` without `--color` or `-F` prints exactly what it prints today and looks up no extra metadata.
- `--color` takes `auto`, `always` or `never`; the value is required. `auto`: standard output is a terminal, and `NO_COLOR` is unset or empty.
- `-F` marks wherever the output goes. Marks: folder `/`, program `*`, service or socket `=`, symlink `@`, named pipe `|`.
- Default SGR codes: `di` `01;34`, `ex` `01;32`, `so` `01;35`, `ln` `01;36`, `pi` `33`, `fi` none.
- An `LS_COLORS` value may hold only digits and `;`. Any other value is ignored.
- Scripts, `fude -c` and `fude --list` load no function files. Init always wins over them.
- No new dependencies.
- Work only in `.worktrees/fude-ls-colours`. Never read `conf/accounts.local`.
- `cargo xtask` and guest boots only when no other session is using them. Take the QEMU lock (`mkdir /Users/jeffrey/dev/os/.superpowers/qemu.lock`) for guest runs, and remove it after.
- Run independent test commands at the same time in one call.
- **Commits:** none per task. `AGENTS.md` requires review before every commit, so tasks 1 to 4 make one candidate, reviewed at the Full tier in task 5.

## Review Focus

1. A user's own function or alias called `command` exists: `only` must refuse, not run that function inside the shell. (Task 3)
2. A name given with its slash, `ls -dF docs/`: prints `docs/`, not `docs//`. (Task 1)
3. A symlink in a folder whose target is gone: listed as a link, no error. (Given by name, it is not found, as today.) (Task 1)
4. An editor's leftovers or a subfolder in the functions folder (`.ls.swp`, `old/`): skipped. (Task 2)
5. `ls --color src`, with the value forgotten: a clear usage error that names the three values. (Task 1)

## Files

| File | Responsibility |
| --- | --- |
| Create `user-std/tools/src/look.rs` | What a file is, its mark, its colour, when colour is on |
| Modify `user-std/tools/src/lib.rs` | `pub mod look`; columns that know visible width |
| Modify `user-std/tools/src/specs.rs`, `src/bin/ls.rs` | The two options and their output |
| Create `fude/share/functions/ls` | The wrapper |
| Modify `fude/src/config.rs`, `fude/src/main.rs` | The folder and loading it |
| Modify `fude/src/builtins.rs` | `only` and `always` |
| Create `xtask/src/functions.rs`; modify `xtask/src/image.rs`, `xtask/src/main.rs` | The files in `/sys`; the guest boot `fude-ls` |
| Create `docs/subsystems/fude/`, `docs/users/fude/listing-files.md` | The user page and its landing page |

---

### Task 1: `ls --color` and `ls -F`

**Files:** `user-std/tools/src/{look.rs,lib.rs,specs.rs,bin/ls.rs}`; tests in `user-std/tools/tests/{look.rs,ls.rs}`.

**Interfaces, produced in `tools::look`:**

```rust
pub enum Kind { Folder, Program, Service, Link, Pipe, Other }   // Copy, Debug, Eq
pub fn kind(m: &Metadata) -> Kind;
impl Kind { pub fn mark(self) -> Option<char>; }

pub enum When { Auto, Always, Never }
impl When {
    pub fn parse(word: &str) -> Option<When>;
    pub fn on(self, terminal: bool, no_color: Option<&OsStr>) -> bool;
}

pub struct Colours { /* private */ }
impl Colours {
    pub fn new(ls_colors: Option<&str>) -> Colours;
    pub fn code(&self, kind: Kind, name: &str) -> Option<&str>;
}
```

In `lib.rs`: `pub fn columns_of(cells: &[(String, usize)], width: usize) -> Vec<String>`, where each cell is its text and its visible width. `columns` keeps its signature and calls it.

- [ ] **Step 1: Write the failing tests in `tests/look.rs`**

```rust
#[test]
fn defaults() {
    let c = Colours::new(None);
    assert_eq!(c.code(Kind::Folder, "d"), Some("01;34"));
    assert_eq!(c.code(Kind::Program, "p"), Some("01;32"));
    assert_eq!(c.code(Kind::Service, "s"), Some("01;35"));
    assert_eq!(c.code(Kind::Link, "l"), Some("01;36"));
    assert_eq!(c.code(Kind::Pipe, "q"), Some("33"));
    assert_eq!(c.code(Kind::Other, "f"), None);
}

#[test]
fn ls_colors_changes_what_it_names() {
    let c = Colours::new(Some("di=35:*.md=33:*.tar.gz=31:zz=1:fi=2:ex="));
    assert_eq!(c.code(Kind::Folder, "x.md"), Some("35")); // the kind wins
    assert_eq!(c.code(Kind::Other, "x.md"), Some("33"));
    assert_eq!(c.code(Kind::Other, "x.tar.gz"), Some("31"));
    assert_eq!(c.code(Kind::Other, "x"), Some("2"));
    assert_eq!(c.code(Kind::Program, "x"), None); // an empty value: no colour
    assert_eq!(c.code(Kind::Link, "x"), Some("01;36")); // left out: the default
}

#[test]
fn ls_colors_cannot_send_other_escapes() {
    let c = Colours::new(Some("di=1\x1b]0;x\x07:ex=31m:*.md=a:ln"));
    assert_eq!(c.code(Kind::Folder, "d"), Some("01;34"));
    assert_eq!(c.code(Kind::Program, "p"), Some("01;32"));
    assert_eq!(c.code(Kind::Other, "x.md"), None);
}

#[test]
fn when() {
    assert!(When::parse("auto").unwrap().on(true, None));
    assert!(When::Auto.on(true, Some("".as_ref())));
    assert!(!When::Auto.on(true, Some("1".as_ref())));
    assert!(!When::Auto.on(false, None));
    assert!(When::Always.on(false, Some("1".as_ref())));
    assert!(!When::Never.on(true, None));
    assert!(When::parse("yes").is_none());
}

#[test]
fn columns_line_up_by_what_is_seen() {
    let cells = [("\x1b[31ma\x1b[0m".to_owned(), 1), ("bb".into(), 2), ("c".into(), 1)];
    assert_eq!(tools::columns_of(&cells, 8), ["\x1b[31ma\x1b[0m   c", "bb"]);
}
```

If two extensions match, the last one in `LS_COLORS` wins.

- [ ] **Step 2: Write the failing tests in `tests/ls.rs`**

Set up a folder with `docs/`, `run` (mode 0755), `notes`, `link` (to a missing target) and a socket `sock` (`UnixListener::bind`). Run `ls` with `LS_COLORS`, `NO_COLOR` and `COLUMNS` removed from the environment.

| Test | Arguments | Expected standard output |
| --- | --- | --- |
| `ls_bare_is_unchanged` | none | `docs\nlink\nnotes\nrun\nsock\n` |
| `ls_dash_f_marks_each_kind` | `-F` | `docs/\nlink@\nnotes\nrun*\nsock=\n` |
| `ls_color_always_colours_the_name_only` | `--color=always -F docs run notes -d` | `\x1b[01;34mdocs\x1b[0m/\nnotes\n\x1b[01;32mrun\x1b[0m*\n` |
| `ls_color_auto_is_plain_without_a_terminal` | `--color=auto` | same as bare |
| `ls_color_always_ignores_no_color` | `--color=always -d docs`, `NO_COLOR=1` | `\x1b[01;34mdocs\x1b[0m\n` |
| `ls_does_not_double_a_slash` | `-dF docs/` | `docs/\n` |
| `ls_dash_l_looks_at_the_name_only` | `-lF run` | ends ` run*\n`; mode, owner and size columns as with `-l` |
| `ls_color_needs_a_known_value` | `--color src`, then `--color=yes` | exit 2; standard error contains `auto, always or never` |

- [ ] **Step 3: Run both and see them fail**

Run: `cargo test --manifest-path user-std/Cargo.toml -p tools --test ls --test look`
Expected: does not compile (`look` not found).

- [ ] **Step 4: Implement**

- `kind` uses `symlink_metadata`'s file type: link, folder, then a file with any of `0o111` is a program, another file is `Other`. On Sumi a node that is neither folder nor file is a `Service`; on the Mac use `FileTypeExt` for sockets and pipes, and `Other` for the rest.
- `ls` options: `--color` (`value: Some("WHEN")`, about `colour names by kind: auto, always or never`) and `-F` (long `classify`, about `mark each name's kind: / * = @ |`). Refuse an unknown value with the spec's `usage_error`, in the text `--color takes auto, always or never`.
- Names are looked up when `-l`, `-F` or active colour needs it, not otherwise. A failed lookup prints the name plain.
- A coloured name is `\x1b[<code>m<name>\x1b[0m`; its mark follows the reset. A name that already ends in `/` gets no mark.
- Update the doc comment at the top of `ls.rs`.

- [ ] **Step 5: Run all of the tools' tests**

Run: `cargo test --manifest-path user-std/Cargo.toml -p tools`
Expected: PASS, with the existing `ls` tests unedited.

### Task 2: Function files and the wrapper

**Files:** `fude/share/functions/ls`, `fude/src/config.rs`, `fude/src/main.rs`; test `fude/tests/functions.rs`.

**Interfaces, produced in `fude::config`:**

```rust
pub const SYSTEM_FUNCTIONS: &str = "/sys/share/fude/functions";
/// `$FUDE_FUNCTIONS` as `shell` has it, else SYSTEM_FUNCTIONS.
pub fn functions_dir<SE: ShellExtensions>(shell: &Shell<SE>) -> PathBuf;
/// Whether `dir` ships a function called `name`: false for a name with a `/` or a leading dot.
pub fn is_shipped(dir: &Path, name: &str) -> bool;
/// The function files in name order, then the init file.
pub async fn load_startup<SE: ShellExtensions>(shell: &mut Shell<SE>, init: Option<&Path>);
```

- [ ] **Step 1: Create the wrapper `fude/share/functions/ls`, exactly**

```sh
# Colours and marks for `ls` on a terminal. In a pipe or a file, `ls` stays plain.
#
# To change this, define your own `ls` in ~/.config/fude/init.
# To remove it, put `unset -f ls` there. LS_COLORS changes the colours.
ls() {
    if [ -t 1 ]; then
        command ls --color=auto -F "$@"
    else
        command ls "$@"
    fi
}
```

- [ ] **Step 2: Write the failing tests in `fude/tests/functions.rs`**

Each uses `common::shell()`, sets `FUDE_FUNCTIONS` in the shell with `common::run`, then calls `load_startup`.

- `functions_load_in_name_order_and_init_wins`: files `a` (`X=a; f() { X=shipped; }`) and `b` (`X=$X-b`), and an init with `f() { X=mine; }`. After loading `$X` is `a-b`; after running `f` it is `mine`.
- `init_can_remove_one`: init `unset -f f`; `shell.funcs().get("f")` is `None`.
- `leftovers_are_skipped`: `.f.swp` holding `X=bad` and a folder `old/`; `$X` stays unset.
- `a_broken_file_does_not_stop_the_rest`: `a` holds `f() {`, `b` holds `X=b`; `$X` is `b`.
- `a_missing_folder_is_fine`: the init file still loads.
- `scripts_load_none`: run the `fude` binary on a script holding `type f` with `FUDE_FUNCTIONS` set to a folder that ships `f`; standard output does not contain `f is a function`. The same with `-c`.
- `the_shipped_wrapper_is_plain_in_a_pipe`: source `fude/share/functions/ls` in a script run by the binary, then `ls -d /bin | cat` and `ls -d /bin`, with standard output a pipe. Output is `/bin\n/bin\n`.

- [ ] **Step 3: Run and see them fail**

Run: `cd fude && cargo test --test functions`
Expected: does not compile (`load_startup` not found).

- [ ] **Step 4: Implement**

`load_startup` sources each regular file whose name does not start with a dot, then the init file, through the existing `load_init`. Replace both calls to `load_init` in `main.rs` (host and Sumi) with it, still only when `interactive`.

- [ ] **Step 5: Run Fude's tests**

Run: `cd fude && cargo test`
Expected: PASS.

### Task 3: `only` and `always` act on the program

**Files:** `fude/src/builtins.rs`; tests in `fude/tests/narrow.rs`.

**Interfaces:** consumes `config::functions_dir` and `config::is_shipped` from task 2.

- [ ] **Step 1: Write the failing tests in `narrow.rs`**

Each sets `FUDE_FUNCTIONS` in the shell to a folder holding a file `prog`.

- `only_runs_the_program_behind_a_shipped_function`: after `prog() { ./inner; }`, `only project -- prog a 'b c'` exits 0 and launches once, with program name `prog`, args `["a", "b c"]`, and its narrowing's folders `[cwd/project]`. Repeat with `alias prog=./inner` instead of the function.
- `always_takes_a_shipped_functions_name`: after `prog() { command prog x; }`, `always prog = project` exits 0, and running `prog` launches `prog` once, with `by_rule` true.
- `only_refuses_when_command_is_not_the_builtin`: with `expand_aliases` on and `prog() { ./inner; }`, after `command() { ./inner; }` and after `alias command=eval`, `only project -- prog` exits 2, says `only: command is a shell function` or `an alias`, and launches nothing.
- `a_shipped_name_excuses_no_other`: with `f() { ./inner; }`, both `only project -- f` and `always f = project` exit 2, with today's messages.

`prog` must resolve through `PATH`: make an executable `prog` in the test's folder and set `PATH` in the shell to it.

- [ ] **Step 2: Run and see them fail**

Run: `cd fude && cargo test --test narrow`
Expected: the first three new tests FAIL, with `is a shell function` for a status of 0 or the wrong name; every existing test passes.

- [ ] **Step 3: Implement**

- `not_a_program` skips its alias and function checks when the name is shipped. The builtin and keyword checks still apply, so a file called `cd` changes nothing.
- When `only` skipped a function or alias, its script runs `<ONLY_VAR>=… command <words>`, because `command` does not look at functions. First refuse if `command` itself is a function or an alias. Every other command keeps today's script.
- Extend the comments that say why programs only are narrowed, and `only`'s and `always`'s help text: a name with a file in the functions folder means the program.

- [ ] **Step 4: Run Fude's tests**

Run: `cd fude && cargo test`
Expected: PASS, with `only_refuses_what_is_not_a_program` and `always_refuses_what_is_not_a_program` unedited.

### Task 4: The image, the guest boot and the documentation

**Files:** `xtask/src/{functions.rs,image.rs,main.rs}`, `docs/subsystems/fude/{README.md,subsystem.toml}`, `docs/users/fude/listing-files.md`, `docs/users/README.md`, `docs/README.md`, `docs/invariants.md`.

**Interfaces:** `xtask::functions::files(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String>`, added to `made_sys_files`.

- [ ] **Step 1: Write the failing test `the_image_holds_fudes_functions` in `image.rs`**

As `kibi_syntax_files_in_the_image`: `share/fude/functions/ls` in `/sys` equals `fude/share/functions/ls` byte for byte, with mode `0o644`, and is the only file in that folder.

- [ ] **Step 2: Implement `functions::files`, then run** `cargo test -p xtask image`. Expected: PASS.

- [ ] **Step 3: Add the guest boot `fude-ls`** (`FUDE_LS`), last in `FUDE_BOOTS`, so the length becomes 23. Update the test that lists the boots' names and the six that count them. It types these lines, and `checker` must report each result:

| Typed | Expected |
| --- | --- |
| `cd /tmp; type -t ls > a.out` | `a.out: function` |
| `command() { echo "$@" > b.out; }; ls /sys; unset -f command` | `b.out: ls --color=auto -F /sys` |
| `ls -d /sys \| grep -c '^/sys$' > c.out` | `c.out: 1` |
| `command ls -dF /sys /bin/ls /svc/accounts`, its lines counted | `d.out: 3` |
| `command ls -d --color=always /sys /bin/ls`, its colours counted | `e.out: 2` |
| `only -- ls /home 2> f.out; echo $? > g.out` | `f.out: ls: /home: not found`, `g.out: 1` |
| `always ls = /tmp; ls /home 2> h.out; echo $? > i.out; always -r ls` | `h.out: ls: /home: not found`, `i.out: 1` |
| `ls -d /sys > j.txt & wait $!`, its status and output | `j.out: 0 /sys` |
| a function of the wrapper's shape around `sessiontest rawmode`: Ctrl+C | `k.out: 130` |
| the same: Ctrl+Z, `jobs`, `fg`, Ctrl+C | `l.out: [1]+  Stopped`, `m.out: 130` |
| the same as a stage of a pipeline | one job (`o.out: 1`), `q.out: 130` |
| `unset -f ls; type -t ls > n.out` | `n.out: file` |

`sessiontest rawmode` stands for a long listing, which `ls` ends too fast to interrupt. The rows differ from the approved plan's in names and files only, so that each result is one line `checker` can report.

**Found by this boot and the review after it (2026-12-22):** a program stopped under the `command` builtin was lost: `jobs` did not list it and `fg` could not reach it; so was one stopped in a function that is a stage of a pipeline. The wrapper starts `ls` through `command`, so brush patch 23 (`third_party/brush/SUMI.md`) keeps both.

**In Suzuri:** the `graphical` boot (`xtask/src/desktop/login.rs`) types `ls` after a real login, on the terminal and in a pipe, and its window closes only if the wrapper is there; its `network-tools.png` shows the colours and marks. The `terminal` boot's Suzuri has no `/sys` in its view, so `ls` is bare there.

If a row's literal output differs on Sumi for a reason unrelated to this change, correct the row and record why.

- [ ] **Step 4: Update the documentation**

- User page `docs/users/fude/listing-files.md`: what the marks and colours mean, that pipes stay plain, how to replace or remove the wrapper, one worked `LS_COLORS` example, `NO_COLOR`, and `only ls` using the bare `ls`. Sources: `fude/share/functions/`, `fude/src/config.rs`, `fude/src/builtins.rs`, `user-std/tools/src/look.rs`, `user-std/tools/src/bin/ls.rs`. Status `draft` until the code commit exists.
- `docs/subsystems/fude/`: `users = ["listing-files"]`. Give each other publication an exclusion that says its material still lives in the existing design and invariants, and has not moved.
- `docs/invariants.md`: a new entry, **"`only` and `always` narrow the program, never a function of its name"**, with *Why*, *Where* and *Checked by* naming task 3's tests.
- Links from `docs/users/README.md` and the subsystem table in `docs/README.md`.

- [ ] **Step 5: Run the checks.** The first three are independent; start them together:

```
cargo test --manifest-path user-std/Cargo.toml -p tools
(cd fude && cargo test)
cargo test -p xtask
```

Then, with xtask free: `cargo xtask fude-check`, `cargo xtask docs check`, `cargo xtask docs build`. Expected: all pass.

- [ ] **Step 6: Guest runs.** With the QEMU lock held: `cargo xtask test --boots`. Expected: every boot passes, `fude-ls` and the existing `fude-*` boots included. Then run `cargo xtask fude-eye` with `ls /sys` on screen, and look at the screenshot for colours, marks and alignment.

- [ ] **Step 7: Measure the cost.** In a guest, time `command ls` and `command ls --color=always -F` over a directory of 1,000 files, five runs each. Record both medians in the session. There is no target; report the result to the owner. Measured 2026-12-22 (aarch64 guest under TCG, a home on Kura, six runs each): 0.012 s bare, 0.67 s with both options, about 0.66 ms for each file looked up.

### Task 5: Review and commit

- [ ] **Step 1:** Commit the approved spec and this plan by themselves, after one Light-tier review.
- [ ] **Step 2:** Stage tasks 1 to 4 by path. Record HEAD and `git write-tree`. Tier: **Full**, because the change touches what a program may reach.
- [ ] **Step 3:** Get a verifier pass, then a **PASS** from a fresh spec reviewer and from a separate fresh quality reviewer, each on that tree. Use the roles in `.codex/agents/`.
- [ ] **Step 4:** Commit as `fude: colours and marks for ls, through a wrapper anyone can replace`. Then set the user page to `current` with that commit in `verified_at`, as a second reviewed commit, and run both docs commands again.
- [ ] **Step 5:** Stop. Merging into main and pushing are the owner's call.
