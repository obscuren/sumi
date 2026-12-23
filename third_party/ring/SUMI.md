# ring in Sumi

This is a vendored copy of ring 0.17.14, the cryptography under `rustls` in `sumi-tls`
(phase 12 part B: `user-std/sumi-tls`). Licence: Apache-2.0 and ISC, see `LICENSE`,
`LICENSE-BoringSSL` and `LICENSE-other-bits` (kept as upstream).

- Upstream: https://github.com/briansmith/ring
- Release: 0.17.14, upstream commit `2723abbca9e83347d82b056d5b239c6604f786df`
  (`.cargo_vcs_info.json`, which also says `dirty`: the release has generated files that are
  not in upstream's repository, `pregenerated/`).
- Vendored: 2026-12-23, from the crate as published on crates.io (sha256
  `a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7`, the index's checksum),
  every file (391), **byte for byte**, in a commit of its own. The folder in it is git's tree
  `1b13f04bce36551a106cccbd8b403f4b2035f02e`: made of the content, so a rebase keeps it. The
  crate has no `.gitignore`, and no rule of this repository hides any of its files. Its `Cargo.lock` is
  upstream's and unused (`user-std/Cargo.lock` decides). No text file ends its lines with
  CR LF; `.gitattributes` marks the tree `-text` all the same, so git keeps every byte
  whatever `core.autocrlf` says.
- `pregenerated/*.o` are upstream's prebuilt objects for Windows. No build for Sumi or the Mac
  uses them.

## The check (invariant T11)

    git diff 1b13f04bce36551a106cccbd8b403f4b2035f02e HEAD:third_party/ring

shows every change Sumi made to upstream's release, and nothing else: today the three lines
below and this file. A change that is not listed here is a mistake.

## Sumi's changes

ring knows no `target_os = "sumi"`. One line each:

1. `build.rs`, `LINUX_ABI`: `"sumi"`. Sumi's programs are ELF with the System V calling
   convention, so they take the assembly made for Linux (`*-elf.S`, `*-linux64.S`).
2. `build.rs`, `configure_cc`: `|| target.os == "sumi"`. Compiled without a system's headers
   (`-nostdlibinc`, `RING_CORE_NOSTDLIBINC`), as upstream does for wasm32 and for musl on ARM.
3. `src/rand.rs`: `target_os = "sumi"`. `SystemRandom` works there, through `getrandom`.

Nothing else is needed. On x86-64 ring asks the CPU itself (`cpuid`) which instructions it
has. On ARM it has no way to ask Sumi, so it uses only what every ARMv8-A CPU has: NEON, but
neither the AES nor the SHA-2 instructions. That is slower, and as safe: the code it uses
instead takes the same time whatever the key is.

## How Sumi builds it

`user-std/Cargo.toml` puts this copy in place of the registry's:

    [patch.crates-io]
    ring = { path = "../third_party/ring" }

so `rustls` and `rustls-webpki` both get it, on the Mac (host tests) and on Sumi. It takes its
default features (`alloc`, `dev_urandom_fallback`).

**Random numbers.** ring gets them from `getrandom` 0.2, which does not know Sumi either.
`user-std/sumi-tls/src/random.rs` gives it the kernel's `random_get`, which is as good as the
kernel's seed (invariant X10): on a machine that gives no random seed the kernel takes the
clock, with a warning in its log only.

**The C compiler.** Its build script compiles C and assembly with the `cc` crate, which reads
`CC_<arch>_unknown_sumi`, `CFLAGS_...` and `AR_...`. `c_compiler` in
`xtask/src/std_toolchain.rs` sets them for every `user-std` build and says why each flag is
there. The other compilers, archivers and flags the crate would read, such as `CFLAGS`, are
removed from the build (`other_c_variables`): look for new ones when `cc` is updated. The
target it names is Linux with musl, as for Sumi's other C. That changes nothing in ring: its
C, headers and assembly never ask for Linux, and with 0.17.14 each file gives the same
machine code for a target without a system (`-none-elf`), on both guests. Check this again
when updating.

**The stack.** No C function of 0.17.14 has a frame over a page (the largest has about
2.6 KiB), so `-fstack-clash-protection` adds nothing to it today. The assembly is not the
compiler's to protect. On x86-64 its functions with a frame that depends on the key's size
(`bn_mul_mont` and its kind) touch each page themselves; on ARM those frames stay under a
page for the largest key ring takes (8192 bits).

**The red zone.** `-mno-red-zone` holds for the C only. Some x86-64 assembly keeps values below
the stack pointer (`fiat_curve25519_adx_mul.S`). Nothing in Sumi writes there while a program
runs. Whatever comes to do so, such as a signal handler on the program's own stack, must leave
those 128 bytes alone.

Its registry dependencies come through Cargo and are pinned by `user-std/Cargo.lock`:
`cfg-if`, `getrandom` 0.2.17, `untrusted` 0.9.0, and `cc` 1.11.3 for the build script. Cargo
locks those of other systems too: `libc`, `wasi`, `windows-sys` 0.52.0 and `windows-targets`
0.52.6 with its eight `windows_*` crates. No build for Sumi compiles them.

## Updating

Cargo does not watch `pregenerated/`: after a change to a file there, delete the target folder
of each build that uses ring, or the old objects stay. For `cargo xtask` these are
`target/user-std` (x86-64), `target/sumi/aarch64/cargo/user-std` (ARM) and
`target/user-std-host` (the tests on the Mac).

Copy the new release over this tree in one commit (byte for byte, as above), then apply the
changes above again in a second one. Put the id of the new release's tree in this file and in
invariant T11 (`docs/invariants.md`): `git rev-parse COMMIT:third_party/ring`, where COMMIT is
the first of the two.
