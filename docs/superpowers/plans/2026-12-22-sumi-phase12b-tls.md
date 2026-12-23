# Phase 12, part B: TLS and `https` — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development
> (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** `fetch https://…` works on Sumi, and admins decide which authorities are trusted.

**Architecture:** A library, `sumi-tls`, reads the trusted and blocked certificates and returns a
`rustls` client configuration that enforces them. `fetch` is its first user. The main list is a
sealed file in `/sys`. The admin's two folders are in `/etc/certs`, made by `kurafsd`.

**Tech Stack:** `rustls` 0.23.43 (`default-features = false`, features `ring`, `std`, `tls12`: the
defaults would bring in `aws-lc-rs`), `ring` 0.17.14 (vendored, patched), `rustls-webpki` 0.103.15,
`rustls-pki-types` 1.15.1, `webpki-roots` 1.0.9 (tests and the certificate file only), `getrandom`
0.2.17 with `custom` (Sumi only). All are in the Mac's Cargo cache: nothing is downloaded.

**Spec:** `docs/superpowers/specs/2026-12-22-sumi-phase12-https-design.md`, §5 to §8.

**Trial to copy from (throwaway, not to be merged):** `.worktrees/spike-tls/spike`: `ring`'s patch
(3 lines), `build.sh` with the C compiler's settings, `src/main.rs`.

## Global Constraints

- No way to skip the certificate check, in the library or in `fetch`.
- Fail closed: every case in §5.2 of the design makes no connection, and its message names the file.
- What an admin blocked stays blocked, also with `--ca-cert`.
- Admin rights are never tested as uid 0 (invariant N10). `/etc/certs` is protected by its modes.
- TLS 1.3 and 1.2 only.
- Private keys in the repository are test keys only, in a folder that says so.
- Tests on the Mac are focused: `cargo test --manifest-path user-std/Cargo.toml -p <crate>`, never
  `--workspace`. `cargo xtask` only while no other session uses it. QEMU only with the owner's word
  and the QEMU lock. Never touch `conf/accounts.local`, a personal disk or a personal pool.
- Each entry in `docs/invariants.md` stands on its own.
- Each task is a Full-tier change: verifier, spec review and quality review, each PASS, then the
  coordinator commits.

## Review Focus

1. A server that sends only its own certificate and an intermediate, whose authority is blocked: the
   root is not in the chain it sends, and the message must still say "blocked", not "unknown".
2. An authority's key in two certificates (a renewed root, or a cross-signed one), one of them
   blocked: both are refused.
3. A `.pem` file saved on Windows (CR LF), with no newline at its end, or with text around the
   certificates: read as it should be.
4. A URL with a numeric address, a capital letter or a dot at the end of the host: the name check
   uses the right name.
5. A server that ends the connection without TLS's own end: a page of known length that came whole
   is a success, one of unknown length is a failure and leaves no file.

---

### Task 1: `ring` for Sumi

**Files:**
- Create: `third_party/ring/` (the published crate, every file), `third_party/ring/SUMI.md`,
  `user-std/sumi-tls/{Cargo.toml,src/lib.rs,src/random.rs}`
- Modify: `.gitattributes`, `user-std/Cargo.toml` (member, default member, `[patch.crates-io]`),
  `user-std/Cargo.lock`, `xtask/src/std_toolchain.rs`, `docs/invariants.md` (a rule of its own for
  `ring`, in the form of T10)

**Two commits**, as invariant T10 asks for smoltcp: first the crate byte for byte, then everything
else.

**Interfaces — produces:**
- `sumi_tls::provider() -> Arc<rustls::crypto::CryptoProvider>` (`ring`'s).
- On Sumi `getrandom` 0.2 gets its bytes from the kernel's `random_get`, as Fude's does.
- `std_toolchain::c_compiler(guest, tools) -> Vec<(String, OsString)>`: `CC_…`, `CFLAGS_…` and
  `AR_…` for `<arch>_unknown_sumi`, used by `build_command` and so by every `user-std` build.
  `CFLAGS`: `--target=` with `guest.c_target()`, the target of Sumi's other C code, `-U__musl__`
  (else clang's own `<stddef.h>` looks for a system header that is not there), then `-ffreestanding
  -fPIC -fstack-clash-protection -Werror=unused-command-line-argument`, and `-mno-red-zone` on x86.
  `-fstack-clash-protection` keeps a large frame from jumping the guard page, as in every C program
  for Sumi (`xtask/src/c.rs`, M10). `clang` ignores it for the `-none-elf` targets the trial used,
  and the last flag makes such a silence an error. `AR` is `LlvmTools::find()`'s `ar`.
  `build_command` then answers a `Result`, and its callers (`sdk.rs` too) pass the error on. Fude's
  and kibi's builds do not use it and stay as they are.

- [ ] Vendor `ring` 0.17.14: unpack the `.crate` in the Cargo cache (`registry/cache`; the unpacked
      copy in `registry/src` has a file of Cargo's own). Its sha256 is
      `a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7`, the checksum in Cargo's
      copy of the crates.io index. First commit.
- [ ] Write `c_compiler_is_set_for_both_targets` in `std_toolchain.rs`: the three variables for each
      guest with the values above. See it fail, then implement.
- [ ] Add the patch, `SUMI.md` (in the form of `third_party/smoltcp/SUMI.md`), and the crate.
- [ ] Host test `the_provider_makes_a_configuration`:
      `ClientConfig::builder_with_provider(provider())` with TLS 1.3 and 1.2 succeeds.
- [ ] Build `sumi-tls` for x86_64 and aarch64 as `build.sh` does, but in this tree: both link, and a
      function of `ring`'s with a frame over a page, if it has one, touches each page (look at the
      disassembly). The lock keeps its `cc` 1.11.3 (the trial had 1.15.0), so this build is what
      shows that it is enough.

### Task 2: The certificate file

**Files:**
- Create: `third_party/mozilla-certs/{trusted.pem,LICENSE,SUMI.md}`,
  `user-std/sumi-tls/tests/trusted_file.rs`, `user-std/sumi-tls/examples/write_trusted.rs`
- Modify: `xtask/src/image.rs` (`made_sys_files`), `docs/hierarchy.md`

**Interfaces — produces:** `/sys/share/certs/trusted.pem`, mode `0644`, in every `/sys` image.
Before each certificate are comment lines with its name and its SHA-256 fingerprint. Before
TUBITAK's is also the line `Names: .tr`.

- [ ] Write the tests, each failing without the file:
  - `every_certificate_has_its_fingerprint`: 121 certificates, each with the SHA-256 beside it.
  - `every_certificate_is_mozillas_anchor`: the set of trust anchors made from the file, limits
    included, equals `webpki_roots::TLS_SERVER_ROOTS`.
  - `one_authority_is_limited`: exactly one `Names:` line, `.tr`.
  - in xtask, `the_certificates_are_in_the_image`: path, mode, bytes.
- [ ] `write_trusted` reads the pinned crate's source and writes the file. `SUMI.md` says how to run
      it, the crate's version and its checksum. The licence is CDLA-Permissive-2.0.

### Task 3: `sumi-tls`

**Files:**
- Create: `user-std/sumi-tls/src/{pem,trust,verify,error}.rs`, `user-std/sumi-tls/tests/certs/`
  (test authorities and servers, with `make.sh`, which made them), `user-std/sumi-tls/tests/tls.rs`
- Modify: `user-std/sumi-tls/src/lib.rs`

**Interfaces — produces:**
- `client_config() -> Result<Arc<ClientConfig>, Error>` and `client_config_with(roots: &Path) ->
  Result<Arc<ClientConfig>, Error>`.
- `Error { NoDate, File { path: PathBuf, why: String } }` with `Display`: `this system does not know
  the date, so it cannot check certificates` and `cannot use PATH: WHY`.
- `explain(e: &std::io::Error) -> Option<String>`: for a failed handshake, the design's sentence
  without `fetch: HOST: ` (§5.5's table). Any other TLS failure, such as a server's own certificate
  that is marked as an authority (`CaUsedAsEndEntity`), a bad signature or an alert from the server,
  gives `the secure connection failed: WHY`, with `rustls`'s words. `None` for what is no TLS
  failure. Text from the server is made harmless as `http::plain` does. Of its names at most the
  first three are shown, without `rustls`'s `DnsName("…")` around them, then `and N more`.
- `client_config_with` reads the given file and `/etc/certs/blocked`. It reads neither `trusted.pem`
  nor `/etc/certs/trusted`, so a fault in those does not stop it.
- Inside: `Places { trusted_file, trusted_dir, blocked_dir }`, so that tests use their own folders.

**Behaviour:**
- **PEM.** A line is a marker only if, without its line end and trailing blanks, it is exactly
  `-----BEGIN CERTIFICATE-----` or `-----END CERTIFICATE-----`. Any other line that contains `-----`
  is an error (design 5.2 has the full rule: also a line with `BEGIN CERTIFICATE` or `END
  CERTIFICATE`, and a NUL byte), as are a marker out of place, an end that is missing, and a body that does not
  decode: neither as base64 nor as a certificate. Each certificate is read with
  `webpki::anchor_from_trusted_cert`, and its failure is an error that names the file. Never use
  `add_parsable_certificates`: it skips what it cannot read. Lines outside a pair are text. `Names:
  .tr` is read in `trusted.pem` only, holds for the next certificate, and any other `Names:` line
  there is an error.
- **Folders.** In `trusted` entries not ending in `.pem` are ignored. In `blocked` any such entry is
  an error, a folder too. An entry ending in `.pem` that is no readable file is an error in both.
- **Blocking**, by the certificate's public key: the key bits (the BIT STRING) of its
  `SubjectPublicKeyInfo`, not the whole structure. A trust anchor holds that structure without its
  outer SEQUENCE and a sent certificate with it, and the same key can stand beside another spelling
  of its algorithm. A key whose bits cannot be found is an error in a file and a refusal in a sent
  chain.
  - Authorities with a blocked key are not among the trusted ones.
  - The verifier refuses a server whose sent chain, its own certificate included, holds a blocked
    key, before anything else. A sent certificate that `webpki` cannot read refuses the server too.
  - When the authority is unknown, or the chain's signature does not fit the trusted authority of
    that name (`BadSignature`), the verifier checks once more with the blocked certificates as
    authorities, by the chain alone (`verify_server_cert_signed_by_trust_anchor`), so that a wrong
    name does not hide it. If that succeeds, the reason is "blocked".
  - Either set of authorities can be empty: on most systems nothing is blocked, and `--ca-cert` can
    name only a blocked one. `rustls` refuses to build a verifier without authorities, so both are
    optional. Without trusted ones every server is unknown, and the check for "blocked" follows.
  - The verifier wraps `rustls`'s own (`WebPkiServerVerifier`), which does every other check.
- **The date.** On Sumi the time comes from the kernel's wall clock through `rustls`'s
  `TimeProvider`. With no date `client_config` answers `NoDate`, and a handshake fails too. On the
  Mac it is `SystemTime`.

- [ ] Test the files first, each case one test with a file of its own: the good file, CR LF, no last
      newline, text around, two in one file, empty, no certificate, a misspelled marker, a marker
      after a blank, a missing end, a body that is no base64, good base64 that is no certificate (in
      both folders and with `client_config_with`), a missing folder, an unreadable file, a name
      without `.pem` in each folder, a subfolder in `blocked`.
- [ ] Test over a real loopback connection with a `rustls` server, TLS 1.3 and 1.2: a good server; a
      wrong name; an unknown authority; expired; not valid yet; blocked by root with the root not
      sent; blocked intermediate; a blocked key in another certificate of the same authority; a
      blocked key through a second trusted path; blocked with `client_config_with`, also when it
      names only the blocked authority; nothing blocked; a blocked authority and a wrong name
      together ("blocked"); a sent certificate that cannot be read; a certificate that signs itself,
      marked as an authority ("the secure connection failed") and not marked (unknown, and accepted
      when `client_config_with` names it); a `.tr` limit kept; a server that offers TLS 1.1 only, if
      the test can make one, else recorded as not tested.
- [ ] `explain` gives each sentence of §5.5 word for word, dates as `date` prints a day.
- [ ] Both guest builds pass.

### Task 4: Who has the files

**Files:**
- Modify: `crates/sumi-kurafs-serve/src/homes.rs` or a new `certs.rs` beside it,
  `user-std/kurafsd/src/{main,mount}.rs`, `fude/src/narrow.rs`, `docs/invariants.md`

**Interfaces — produces:**
- `Fs::certificate_folders(&mut self, now: u64) -> Result<usize, Status>`: makes `certs`,
  `certs/trusted` and `certs/blocked` in the `etc` volume, `0/0/0755`, where they are missing: how
  many it made. It changes nothing that is there, whatever it is. On a read-only pool it makes none.
- `kurafsd` calls it at a normal start, after the homes and before it serves, through `with_room`.
  What it made counts as a home made does, for the tests that stop after a number of commits
  (`exit_after`). A failure that leaves the pool sound is logged, `certificate folders: WHY`, and
  the start goes on.
- `NETWORK` in `narrow.rs` gains `/etc/certs`, kept when the shell's own view has it.
  `ShellView::read` looks at `/` and `/svc` only today. It lists `/etc` too, but only for a
  narrowing with `net`, so that an `/etc` that cannot be listed does not stop every `only`. A shell
  without `/etc/certs` starts the program without it.

- [ ] Tests: made when missing, and a second call makes none; a changed mode and a file of that name
      are left alone; a read-only pool; the owner and mode; an `etc` volume that is full is an error
      and the pool stays sound.
- [ ] Tests in Fude, through `ShellView::read`: `only net` keeps the three paths; without `net`
      none; `only net /etc` keeps `/etc` once; a view without `/etc` keeps the two services.
- [ ] Check which configurations have an `/etc` that `kurafsd` does not serve. If one also has the
      network, say in the report what `fetch https://…` does there.

### Task 5: `fetch`

**Files:**
- Modify: `user-std/tools/{Cargo.toml,src/http.rs,src/fetch.rs,src/bin/fetch.rs,src/specs.rs}`

**Interfaces:**
- `Url` knows `https` (`secure()`), with port 443 by default. `Options` gains `ca_cert:
  Option<PathBuf>`.
- `Network` gains `type Secure: Read + Write`, `fn trust(&mut self, ca_cert: Option<&Path>) ->
  Result<(), String>` and `fn secure(&mut self, stream: Self::Stream, host: &str) ->
  Result<Self::Secure, String>`, which finishes the handshake before it returns. `run` calls `trust`
  before the first `https` address is looked up, and at most once.

- [ ] Tests over the test network, then implement:
  - `https` URLs parse, with and without a port, and print as typed. The default port is not sent in
    `Host`.
  - `http` to `https` is followed. `https` to `http` is refused, and nothing is asked of the second
    server: `fetch: https://a/: refused a redirect to http://b/, which is not encrypted`.
  - a relative redirect keeps the page's scheme: `/x`, `x`, `?q` and `//host/x` from an `https` page
    stay `https` (`Url::join` writes `http:` today).
  - a failing `trust` connects to nobody.
  - Review Focus 4 and 5, and a page of known length that is cut short (kept, as over `http`).
    Without TLS's own end `rustls` answers `UnexpectedEof`: `http.rs` must take that as an end, not
    as a broken connection.
  - `-T` holds during the handshake.
  - each message of §5.5's table, word for word.
- [ ] Remove `NO_TLS`. Update the help text and the completions, which come from the option table.
- [ ] A test over a real loopback connection with the test certificates.
- [ ] Record the size of `fetch` for both architectures before and after.

### Task 6: Checks in Sumi, size and speed

**Files:**
- Create: `user-std/tlsfake/` (a TLS server for tests, on loopback)
- Modify: `user/testconf/login-system.conf`, `xtask/src/{user,net_tools,main}.rs`; for the speed,
  what the cause names

- [x] `tlsfake` serves `/hello` and an 8 MiB page on `127.0.0.1`: 8443 good (for
      `sumi.test` and `127.0.0.1`; the steps ask for `127.0.0.1`), 8444
      wrong name, 8445 unknown authority, 8446 expired, 8447 not valid yet, 8448 ends without TLS's
      own end. The test authority is at `/sys/share/test/tls/ca.pem`, in test images only.
- [x] Login boot steps, both architectures: the good page with `--ca-cert`; each refusal's message;
      a refusal without `--ca-cert`; the admin adds the authority with `cat
      /sys/share/test/tls/ca.pem | sudo tee /etc/certs/trusted/test.pem` and the page comes without
      `--ca-cert`, also under `only net`; the admin blocks it and it is refused, also with
      `--ca-cert` and under `only net`. If `sudo` does not pass its input on, use `/tmp` and say so
      in the manual.
      Done, with the admin's steps in the `fude-net` boot, whose shell has pipes and `only`.
- [x] **Speed**, with superpowers:systematic-debugging: find where the time goes with 8 MiB over TLS
      on loopback (about 3 s in the trial, 0.1 s without TLS) before any change. First measurement:
      the same with `set_nodelay(true)`. Fix the cause where it is. Aim: under 0.5 s on ARM with the
      Mac's own CPU. `tlsfake`'s time is logged, not checked, on x86.
      Done: the cause was delayed ACKs on `lo`, fixed in `netd` (NET6). Measured 139 ms after it; no
      boot checks a limit, `loopback_bulk_never_waits_for_a_delayed_ack` guards the cause.
- [x] **Size:** measure the free frames of the login boot on x86. If they are under
      `ROOT_FRAMES_FLOOR`, first keep `tlsfake` out of the RAM image; lower the limit only for what
      `fetch` and the certificates themselves take, and write why beside the number.
      Done: 107,129 frames, over the limit, which stays at 107,000.

### Task 7: Manuals and rules

**Files:** `docs/invariants.md` (the design's rules 2 to 4), `docs/hierarchy.md`,
`docs/{users,administration,developers,internals,reference}` as `docs/AGENTS.md` asks, the
networking pages that say `https` is missing, this phase's follow-ups.

- [ ] Administration page, "Date and time": say "Sumi reads the file once, when it starts" (now it
      can be read as "read-only").
- [ ] Users: `fetch` with `https`, each message and what to do.
- [ ] Administrators: add, remove and block an authority; what refuses and why; how the list is
      updated.
- [ ] Developers: `client_config`, one example that compiles, the views a service needs.
- [ ] Reference: the options, the files, the messages.
- [ ] Renew the pages that wait for it, once, and run `cargo xtask docs check`: green.
