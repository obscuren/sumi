# Fude, Sumi's shell: early design

Status: early design from a talk with the owner (2026-12-06). What it should be is settled. How it is built was decided by the owner on 2026-12-07: option B, on brush (§6).
Related documents:
- OS design `2026-12-06-os-design.md` §5.4, §5.9 and §7 (phase 7: first shell).
- Desktop design `2026-12-06-desktop-design.md` §7 (consoles, prompt look in mockup 05) and §8.13 (the Files shell pane and the host channel).
- Phase 4 design `2026-12-06-security-ipc-design.md` §2.1 (Unix-style trust; narrowing on request).
- Names: `docs/names.md` (Fude 筆, brush; command `fude`).

Tags: [decided] the owner's decision; [proposal] the designer's call, not objected to; [open] to be decided later.

## 1. What Fude is

The shell the owner lives in: on the text consoles (F1–F5), in the terminal app and in the Files shell pane. The owner builds results by piping, stage after stage, until the output is right; Fude makes that loop fast. [decided]

- **A modern, good-looking shell that speaks POSIX `sh` and bash habits**, not a new language. What you type at the prompt and what you write in scripts is the same language. [decided]
- **Language scope: POSIX `sh` plus the bash features people actually use**: `[[ ]]`, arrays, `local`, brace expansion `{a,b}`, `**` globs, `set -o pipefail`, `$'…'` strings, process substitution `<(…)`. Most bash scripts and `bash -c` command lines run unchanged. It is not bug-for-bug bash; a real bash port can come with the POSIX layer for scripts that need it. [decided]
- **Pipes carry text**, as on Unix. No structured (Nushell-style) pipes and no JSON helpers. [decided]
- **Interactive feel like fish:** suggestions as you type, the command line coloured as you write it, good completions. Good defaults matter more than configurability; it must look and work well out of the box. [decided]

## 2. The piping loop [proposal, not objected to]
1. **Peek:** a key (Alt+Enter) runs the pipeline as typed and shows its first screenful under the prompt, without leaving the editor or adding to history. It never runs on its own (a peek at `… | xargs rm` would delete files).
2. **A real line editor:** long pipelines wrap over several lines; move by word and by pipeline stage; each stage highlighted; unknown commands in red.
3. **History:** fuzzy search on Ctrl+R, favouring commands run in the current folder.
4. **Completion that knows commands:** flags and arguments with a short description.
5. **Suggestions** come from history first, then completions, in dimmed text; → or End accepts.

## 3. Narrowing, Sumi's superpower [decided]
On Sumi a program reaches only the handles it is given at spawn, and Fude is what spawns. So narrowing is built into the shell, out of the box:
- **`only <what> -- <command>`** (built-in) gives the command exactly what is listed: folders (`~/project`, `.`), the network (`net`), and the terminal it runs in (always). Example: `only ~/project net -- claude`; `only . -- npm install` cannot read anything outside the project.
- **`reach <command>`** shows what a command would be given.
- **Profiles:** `profile claude = ~/project net` in the config; used as `only @claude -- claude`.
- **Rules the user writes:** `always npm npx = .` narrows every `npm`/`npx` to the current folder without typing `only`. Fude marks a narrowed command in the line (for example `◇ .`). No rules ship by default.
- Plain commands still get everything the account can reach (phase 4's Unix-style trust model: narrowing is never the default unless the user writes a rule).
- Dependencies: folder narrowing needs per-process namespaces (phase 6) and files (initrd, then Kura in phase 10); `net` needs networking (phase 11). `only` is designed now and works more fully as those land.

## 4. The rest [proposal, not objected to, except where marked]
- **Ctrl+C / Ctrl+Z as on Unix**, without Unix signals: the terminal tells Fude, and Fude acts on the foreground job. Ctrl+C sends it an "interrupt" message it can catch to clean up; a second Ctrl+C kills it. Ctrl+Z suspends it (job suspend, spec'd in phase 4, not yet built); `fg`, `bg`, `jobs` as in bash. Needs the pseudo-terminal and process-service design of phases 6–7.
- **Config is a Fude script:** `~/.config/fude/init`. `profile`, `always`, `alias` and the prompt are ordinary built-ins there; no second config format.
- **The prompt is configurable with a good default** [decided]: the default is the console mockup's `jeff@sumi ~/src/sumi $` (user and host in the theme's blue, the path dimmed); a `prompt` function in `init` replaces it. Git branch and a red exit code after a failure are options, off by default.
- **Names on disk:** installed as `fude` and `sh` (`#!/bin/sh` scripts run in Fude). `bash` stays free for a real bash port; whether Claude Code (phase 14) uses Fude or a ported bash is decided then.
- **Completions** come from the tools: Sumi's own tools describe their flags (generated from their argument parsers); other tools can ship small completion files, as with fish. There are no man pages to mine.
- **The host channel** (desktop design §8.13): a hosting program may pass one at spawn; Fude reports its working directory after each command and accepts "change directory" and "set variable" requests while waiting at its prompt (the Files shell pane, `$sel`, the terminal title).

## 5. Related idea for the console talk
Not Fude's, but started from it: a program started from a text console can **borrow that console's whole screen** (a pixel memory object plus a raw key channel from the display manager), DOS-style, with Ctrl+Alt+Fn still switching and the screen returned to the console when the program exits or crashes; optionally a scaled low resolution (e.g. 320×200) and a 256-colour palette mode. Proposed for the console design talk before phase 7; the owner liked it.

## 6. How to build it [decided: option B, owner, 2026-12-07]

**Decided: B.** Fude is built on brush (https://github.com/reubeno/brush, MIT), starting with brush's own line editor and adding `reedline` later. Why: brush keeps all OS code in one platform layer (`brush-core/src/sys.rs`), spawns external commands through a pluggable `ProcessLauncher`, and needs only a small tokio subset (`rt`, `sync`, `macros`, `io-util`, no mio) off unix. Host-side start: `docs/superpowers/plans/fude-host-notes.md`.

The options as they were weighed:

| | Approach | Trade-off |
|---|---|---|
| A | Everything ourselves in Rust: parser, interpreter, line editor | Full control, built around spawn, handles and narrowing. Biggest job by far: bash's exact quoting, expansion and word-splitting rules take years to get right. |
| B | Build on `brush-core` (an MIT Rust interpreter aiming at POSIX and bash compatibility, about 1,400 compatibility tests) and `reedline` (Nushell's line editor: fish-style hints, highlighting, menus; licence to confirm), brought into the repository and adapted; Fude is the Sumi layer on top | Fastest to bash-level exactness and fish-like editing. Both expect Rust `std` and Unix process control, so they need the partial `std` port to cover spawning and terminals; Sumi owns a fork that drifts from upstream. Designer's lean. |
| C | Our own interpreter around spawn and handles, with `reedline` for editing | Editing nearly free; the hard bash-exactness work stays ours. Fallback if brush is too tied to Unix. |

The choice depends on the partial `std` decision (also due before phase 7), so both are taken together.

## 7. Open
- Which tools exist on day one to pipe through (`grep`, `sort`, `sed`, `awk`, …): written for Sumi, or ported once `std` allows (for example uutils). Part of the phase 7 talk.
- How the interrupt message and job suspension are delivered (pseudo-terminal and process service, phases 6–7).
