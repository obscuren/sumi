# Phase 12 (the wall clock and `https`): follow-ups

Open items from part A (the kernel's wall clock) and part B (TLS) and their reviews. Spec:
`docs/superpowers/specs/2026-12-22-sumi-phase12-https-design.md`; plan of part B:
`docs/superpowers/plans/2026-12-22-sumi-phase12b-tls.md`. The rules are X11, NET12 to NET14 and T11 in
`docs/invariants.md`.

## For the owner to decide

- **A kernel that has only the clock as its seed still answers `random_get`** (X10). The keys of a
  secure connection are then as guessable as the time of the start. The kernel logs a warning, and no
  program can tell. Today's machines are not affected: QEMU's x86 CPU has the random instructions,
  and the ARM machine's device tree gives a seed. Decide before Sumi runs on other hardware, the
  Raspberry Pi among them: refuse, wait for a better source, or let a program ask.
- **`fetch` against a real website** (design §7). QEMU's test network has no internet, so this is the
  owner's check: `fetch -o - https://example.com/`.

## Not checked in a guest

- **A good `https` page by a host's name.** Every step asks for 127.0.0.1. Until the owner's check above,
  only host tests cover the lookup of a name together with the check of the name in the certificate.
- **The date set back while the system runs, and the date lost while a program runs.** `clockd` alone
  may set the clock, and it does so once (X11), so no boot can do either today.

## Whom programs trust

- **Mozilla's "distrust after" dates are not known to Sumi.** Mozilla stops trusting what some
  authorities issue after a certain day. The crate `webpki-roots` has no place for that day, so
  neither `trusted.pem` nor `sumi-tls` knows it. Sumi goes on trusting such certificates until the
  authority leaves the list or an admin blocks it. It needs another source for the list, a line in
  the file (as `Names:` is one), and a check of the certificate's first day in `verify.rs`.
- **A block written with a compressed elliptic-curve key does not match** the same key in its usual
  form (NET13): `sumi-tls` compares the bits as they are written. No server gains by it, since `ring`
  cannot use a compressed key. But such a file in `blocked` does nothing, and nobody is told. Refuse
  the file, if one ever turns up.
- **`cat WRONG | sudo tee /etc/certs/trusted/NAME.pem` leaves an empty file, and that stops all
  `https`.** So does the same in `blocked`. `tee` makes the file before it reads anything, and an empty
  file is a fault (NET12). It also replaces a file of that name without asking, which can undo a
  block. The administrators' page warns of both. A small tool that checks the file first would avoid
  them; the design decided against one.
- **`fetch https://…` under `only` without `net` blames the wrong thing.** It says `cannot use
  /etc/certs/trusted: …` (with `--ca-cert`, `/etc/certs/blocked`), because it reads the files before it
  asks for the network. The person should hear that there is no network.
- **A certificate file has no size limit.** `sumi-tls` reads each file whole (`trust.rs`, `read_file`).
  A huge file in `/etc/certs`, or an endless one given to `--ca-cert`, fills the program's memory up to
  its limit. Only an admin or the person who runs `fetch` can cause it, never a server. Refuse a
  file above a few MiB.
- **The filter for a server's text exists twice:** `plain` and `SHOWN_MAX` in `sumi-tls/src/error.rs` and
  in `tools/src/http.rs`. It keeps a server's terminal commands off the screen, so a fix to one must
  reach the other. Give them one home.

## Speed

- **`ring` on ARM uses neither the AES nor the SHA-2 instructions.** It cannot ask Sumi which the CPU
  has, so it takes what every ARMv8-A CPU has. That is safe, and slower: 8 MiB with AES-256-GCM cost
  59 ms for both sides together, against 11 ms with ChaCha20-Poly1305 (measured once in `fude-net`,
  with the Mac's own CPU, 23 December 2026). Two ways out:
  - `sumi_tls::provider` offers ChaCha20-Poly1305 first on ARM. A few lines, but it helps only where the
    server follows the client's order.
  - The kernel tells programs the CPU's features, and `ring` asks for them. That helps SHA-2 too. It
    needs a new kernel interface and one more changed line in `ring` (`third_party/ring/SUMI.md`, T11).
- **`fetch` does not turn Nagle's algorithm off.** Its request follows the last message of the
  handshake, so it may wait once per connection for the server's ACK. `set_nodelay(true)` would end
  that. Read in the code, not measured.
- **Many small buffers in one `write_vectored` cost a system call each.** `TcpStream` says that it takes
  several buffers, so a `BufWriter` passes a call straight on when its buffers together reach its
  capacity, however small each one is. The data is right. If it
  ever matters, copy small buffers into one block before the call.

## For the desktop's work

- **Keys typed while Super-Tab switches windows can be lost.** The `graphical-hd` boot
  sends Super-Tab and types `exit` 430 ms later. When the switch took longer, the terminal
  got `xit`. Decide whether `windowd` should keep such keys for the new window.
- **That boot should wait for the switch, not for 430 ms** (`xtask/src/desktop/login.rs`, before
  `Type("exit\n")`): for the active title, as it does at `switched-drag.ppm`. Until then it fails
  now and then on x86 (2 of 9 runs on 23 December 2026).

## Memory

- **The login boot on x86 is close to its floor.** Its root job had 107,127 frames on 23 December 2026, and
  the boot fails below 107,000 (`ROOT_FRAMES_FLOOR`).
