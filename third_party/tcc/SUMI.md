# TCC in Sumi

This is a vendored copy of TinyCC (TCC), the C compiler Sumi ships (phase 7.8 spec). Nothing
in it is changed yet; every change Sumi makes will be listed under "Patches" below.

- Upstream: https://repo.or.cz/tinycc.git, branch `mob`
- Commit: `79ba990875c3c316f8cd06672896063e38f40887` (`VERSION` says `0.9.28rc`)
- Vendored: 2026-12-11, `git archive 79ba990` of the local clone fetched for phase 7.8
  (`.superpowers/fetched/tinycc`, owner-approved), whose HEAD is that commit and whose tree
  was clean. The first commit adding this folder is the archive unchanged but for the
  left-out paths below.

## Left out

- `tests/`, `win32/`, `examples/`: not needed to build or run TCC on Sumi (ruling 78-D13).
- `.gitignore`: upstream's ignores `config*.h`, `*.a` and `*_.h`, which would hide Sumi's own
  `third_party/tcc/sumi/config.h` from git. It is not source.
- `.github/`: upstream's CI configuration. It is not source.

## Building

Nothing here is built with `configure` or `make`. xtask will build TCC with its own
commands (phase 7.8, a later task).

## Configuration

Empty until Task 9: Sumi's own `config.h` will go in `third_party/tcc/sumi/`, beside, not in,
upstream's files.

## Patches

None. The folder is upstream's commit `79ba990`, minus the left-out paths. Task 9 and Task 11
add their patches here, each with its reason.

## Check against upstream

In a scratch folder outside the repository, extract the same archive, then compare:

    git -C <tinycc clone> archive 79ba990 | tar -x -C <scratch>
    diff -r -x tests -x win32 -x examples -x .gitignore -x .github -x SUMI.md <scratch> third_party/tcc

It prints nothing today. After Tasks 9 and 11 it prints exactly the patches listed above, and
the folder `sumi/`.

## Licences

- The compiler: LGPL 2.1 (`COPYING`; `RELICENSING` records upstream's relicensing of
  contributors' code). LGPL asks that changed files say so: that is what "Patches" is for.
- `lib/libtcc1.c`: GPL 2 or later with a link exception, so programs linked with `libtcc1.a`
  carry no GPL duty (see the header of that file).
- `lib/atomic.S`: GPL-3.0-or-later with the GCC Runtime Library Exception 3.1 (SPDX
  `GPL-3.0-or-later WITH GCC-exception-3.1`). It is kept in `libtcc1.a` (owner: "Sure keep it").
  The exception lets programs that are linked against it be licensed as their authors choose.
- `include/stdatomic.h`: Apache-2.0 with the LLVM exception (derived from clang's header).
- The rest of `include/` and `lib/` is under TCC's own licence unless a file's header says
  otherwise.

TCC ships in the image with its licence files; Sumi's own repository stays MIT.
