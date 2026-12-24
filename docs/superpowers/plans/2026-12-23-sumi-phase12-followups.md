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

- **Done: keys typed while Super-Tab switches windows.** `windowd` keeps them for the new window
  (D7e).
- **Done: the `graphical-hd` boot and its 430 ms** (`xtask/src/desktop/login.rs`, before
  `Type("exit\n")`). The boot keeps the fixed time, because it now tests that no key is lost.
- **A choice without an answer can cost the next Super-Tab.** The person chooses a window with
  Super-Tab, then clicks or picks another one, and the switcher never answers the first choice,
  for example because that window closed. The next Super-Tab within 2 seconds then does nothing, and
  the person has to press it again. The switcher's answers have no number, so `windowd` can only count
  them. A number in the message would end this. It changes the protocol.
- **The bar and the tray are not told that a press is lost.** When a late frame covers them after a
  press, `windowd` drops the release and clears `Pointer::capture` without a word (`seat_input`, and
  `Pointer::panel` for a bar that is covered). At worst a button looks pressed until the next click.
  They never have the focus, so a focus reset does not fit. Since 16 December 2026.
- **Three more of the same kind, found by a random test of `windowd`.** The launcher gets a mouse press
  but never its release. After Escape or Super frees a locked pointer, the window is told to lift its
  keys, but `windowd` still counts them as held and sends their releases, and sometimes repeats.
  `detach_role` does not free a pointer that the withdrawn surface had locked; no shell surface is known
  to lock one.
- **Closed: a paste typed very fast is refused.** Only the last press had a proof, so the next key could
  take it from a paste. Clipboard presses now keep theirs, and Suzuri and Kami hold back what is typed
  after a copy, a cut or a paste until the desktop has answered (D7s).
- **Super+S, Super+O, a drag or another window right after a paste can still be refused in a Kami app.**
  Their proof ends at the next press. While a paste waits for its answer they wait too, so there is more
  time for that next press.
- **A paste into anything but a field, such as a Kami `Drawing` or `Table`, is lost if a state changes
  before the answer.** The window is built anew, and nothing tells whether it still shows the same
  document. A field keeps its paste. A name for the document, given by the app, would end this.
- **Closed: Suzuri counted the 2 seconds of a wait from the turn of a request.** Several quick pastes could
  hold the keys of a terminal for about 4 seconds. Now both count from the press.
- **Nobody is told of a paste that was refused**, neither the app nor the person. In Suzuri the keys behind
  it are left out too (D7s). It writes a line about that to its error output, but `appd` gives an app none
  (`user-std/appd/src/guest.rs`), so nobody can read it yet.
- **In a Kami app a Return or a click on a button behind a lost paste still goes on**, so it can send a form
  without the text. Suzuri leaves such keys out (D7s).
- **Three rare gaps in what Suzuri does behind a lost paste** (D7s). None was seen in use.
  - Nine or more clipboard presses in one batch: `windowd` cuts no further then, so a Return in the same
    batch as the last paste goes on before its text. The window must not have read for a while.
  - Escape and Super+V in one batch during a drag: the paste is dropped with the drag and not taken for
    lost, so a Return behind it goes on. Read in the code, not seen.
  - A new focus while the keys of a second paste are still down: `leave` (`user-std/suzuri/src/requests.rs`)
    drops its proof and not its press, so Suzuri takes it for lost only at the next key, and leaves that one
    out too.
- **Closed: a click into selected text and Super+V or Super+C right after it could lose the paste or the
  copy in Suzuri.** The refusal of the drag looked like the answer to them. Suzuri asks with `DragCopy` now,
  whose refusal has a number (`DragCancelled`).
- **Closed: many clicks on selected text during a paste, or a desktop that did not read during a drag, ended
  the terminal.** What does not fit into the channel waits (D7s).
- **What is typed into a terminal that is ready for a log-out is lost if the log-out is called off**, as in a
  Kami app. What waited before that goes on, but not from behind a paste that gets no text (D7s).
- **A selection that ends in the same batch as a middle click or Super+V is not offered.** `Pane::input`
  (`user-std/suzuri/src/input.rs`) reports only the last shortcut of a batch, so the desktop does not
  learn of the new primary selection, and a middle click pastes the older one. Read in the code, not
  seen.
- **An app that was just closed still counts for a moment.** `Driver::retire`
  (`user-std/appd/src/driver.rs`) frees the app's place at once. Its job is killed, and nobody waits
  until the memory is back. An app that starts in the next moments counts together with the one that is
  ending. It can only be refused if the desktop is within that app's size of its limit. Apps that end by
  themselves are not affected. Read in the code, not seen.
- **The launcher's list ignores the wheel.** `user-std/sumi-shell/src/guest/launcher.rs` handles the
  mouse button and the keys, but not the wheel. Terminal windows and the panel's menus do handle it.
- **No boot test turns the wheel.** A trial on 24 December 2026 did, once on x86 and once on aarch64:
  up showed older lines in Suzuri, and down went back. A step in the `graphical` boot would keep it so.
  The panel's menus and a real mouse or trackpad have not been tried.

## Memory

- **The login boot on x86 is close to its floor.** Its root job had 107,127 frames on 23 December 2026, and
  the boot fails below 107,000 (`ROOT_FRAMES_FLOOR`).
