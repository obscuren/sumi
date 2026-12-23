# Sumi phase 12: `https` and the kernel's wall clock

**Status:** approved by the owner on 22 December 2026 ("Approved. Build and go"). Points marked
**[owner]** are the owner's decisions of that day. Points marked **[call]** were settled by the
author. A check of the design against the code came back after the approval. Section 10 lists what
it changed.

## 1. What and why

`fetch https://…` works, and so do ordinary Rust programs on Sumi that make TLS connections.
Certificates are checked against a list the system ships, which admins can change. Most of the web,
git and Claude Code need this, and phase 11 left it out on purpose.

A trial found one thing missing below TLS. A certificate is valid between two dates, and most
programs on Sumi cannot learn the date. So this phase has two parts, built in this order:

- **Part A, the wall clock:** the kernel keeps the date, and every program can read it.
- **Part B, TLS:** the certificate files, a shared library, and `https` in `fetch`.

**What the trial showed.** It is throwaway, on branch `claude/spike-tls-ring`, uncommitted. `ring`
0.17.14 and `rustls` 0.23.43 build for both architectures, with three lines added to `ring`. In Sumi
under QEMU, on ARM and x86, TLS 1.2 and 1.3 worked, and certificates with a wrong name, an unknown
authority or a past date were refused. A handshake took about 10 ms on ARM with the Mac's own CPU.

## 2. Goals, non-goals and what would be a failure

**Goals**
1. `fetch https://example.com/` saves the page. A redirect from `http` to `https` works.
2. A Rust program gets a ready TLS configuration from one library call and uses it over
   `std::net::TcpStream`.
3. An admin can add an authority and block one, with `sudo` and a file. Every program started after
   that follows it.
4. `SystemTime::now()` is right in every program, whatever its view.

**Non-goals**
- Serving `https`. The library is for connections a program makes. (Tests have a server.)
- Certificates that one user adds for themselves.
- Checking whether a certificate was revoked (CRL, OCSP).
- Setting the date over the network, or by hand.
- TLS for C programs, and `curl`. C sockets are phase 13, stage 13c.
- Client certificates, and post-quantum key exchange, which `ring` does not have.
- Network access for desktop apps other than the terminal, which have none today.

**It fails, even if pages load, when**
- a program connects although it could not read the admin's changes;
- a program treats an unknown date as 1970 and blames the certificate;
- there is a quiet way to skip the check.

## 3. Approaches considered

**Where the date comes from**

| | For | Against |
|---|---|---|
| **Kernel clock [owner]** | Works in every view. The clock can be corrected later. | A kernel change |
| Show `/dev/rtc0` to more programs | Small | Each view that is forgotten gets 1970 again |

Linux, macOS, FreeBSD and Windows keep the date in the kernel. Fuchsia does too: programs hold a
handle to a clock object, and one service, its timekeeper, sets it.

**How programs get the certificates**

| | For | Against |
|---|---|---|
| **Shared files [owner]** | Simple, nothing extra runs, and C programs can use the files later | A running program may keep the old list until it restarts |
| A trust service, as macOS has | One place decides, and changes apply at once | One more service that must always work; `curl` would need special code |
| The list inside each program | No files | Admins could not change it. Ruled out by goal 3. |

**The cryptography library.** `ring` **[owner agreed to try it; it worked]**. `aws-lc-rs` has
post-quantum key exchange but is much larger and was not tried. `rustls-rustcrypto` is all Rust and
says itself that it is not for production. `rustls` lets us change this later without touching
programs.

## 4. Part A: the wall clock

### 4.1 The kernel

- The kernel holds one value: the wall time at boot, **not set yet**, or **no date**. The wall time
  is that value plus the monotonic clock.
- **`wall_clock_get()`** needs no handle and no right. It returns nanoseconds since 1970 (UTC). It
  returns 0 when the system has no date, and the error `ShouldWait` while nobody has said yet.
- **`wall_clock_set(authority, ns)`** makes "now" equal `ns`. `ns` 0 says that the system has no
  date, so nobody waits for one. `authority` must be the **clock authority** with a new right
  `SET_CLOCK`. It is checked as the power authority is for `system_power`. A time that is not after
  boot, or beyond the year 2262 (`i64::MAX` nanoseconds), is `Invalid` and changes nothing. It may be
  called again, and may move the time either way. Every program sees the new time at its next
  reading.
- Never uid 0: root without the authority cannot set the clock.
- The call numbers are the next free ones when this is built. Phase 13 is being built at the same
  time and may take numbers too, so check `main` first.

### 4.2 Who sets it: `clockd` [call]

A new small service, `clockd`, sets the clock. It is in the first stage, after `devd` and before
`dispd`. Rescue keeps the first-stage services that it does not replace, so `clockd` runs there too
and needs no entry in `rescue.conf`.

- `init` receives the clock authority from the kernel and grants it to `clockd` alone, by a new grant
  `clock_authority`. `sumi-config` refuses the grant to any other service.
- `clockd` reads `/dev/rtc0` once, sets the kernel's clock, logs the time and ends. It has no
  service path. The device is optional in its view, so `clockd` also starts without one. Today only
  `netd`'s `/dev/net0` may be optional outside rescue. `clockd`'s `/dev/rtc0` becomes the second such
  case, for this service and this path alone.
- A reading before 1 January 2026 means that the hardware clock has lost its time. `clockd` then
  logs that and tells the kernel that there is no date. The same goes if there is no clock or it does
  not answer.
- After this only `clockd` sees `/dev/rtc0`. It leaves every other view.

A service of its own keeps the right in one small program, and is where setting the time over the
network would go later.

### 4.3 Programs

- **`std`:** `SystemTime::now()` asks the kernel each time, so a long-running program follows a
  change. Without a date it gives 1970 plus the time since boot, as today, because
  `SystemTime::now()` cannot fail.
- **C programs:** `clock_gettime(CLOCK_REALTIME)` in `sumi-posix` does the same. Phase 13's work is
  changing the same files, so this is coordinated with that session.
- **Programs that wait for `/dev/rtc0` today** (`dispd`, `kurafsd`, `ramfsd`) wait until the kernel
  has a date or says that there is none. They try every 10 ms, keep the limits they have now, and
  carry on without a date when the limit passes, as now. A dead clock battery costs no wait.
- **The desktop:** `dispd` and the panel read the kernel's clock each time they show it. The private
  path by which `appd` asks `dispd` for the time goes, and so does the panel's `SUMI_BOOT_UTC`.

## 5. Part B: TLS

### 5.1 The files

| Path | What | Who changes it |
|---|---|---|
| `/sys/share/certs/trusted.pem` | Mozilla's list of authorities for websites, whole certificates | A system update only (`/sys` is sealed) |
| `/etc/certs/trusted/*.pem` | Authorities the admin adds | Admins, through `sudo` |
| `/etc/certs/blocked/*.pem` | Authorities the admin blocks | Admins, through `sudo` |

- **Source [call]:** `trusted.pem` is written from the certificates in the pinned `webpki-roots`
  crate, which come from Mozilla's published list. The file in the tree says which version. A host
  test checks that each certificate has the fingerprint given beside it and gives the crate's own
  trust anchor.
- **Limits Mozilla sets [call]:** Mozilla trusts one authority, TUBITAK, for names under `.tr` only.
  The certificate does not say so. In `trusted.pem` a line before it does, and the library applies
  it. Such lines count in `trusted.pem` only.
- **The two folders always exist.** `kurafsd` makes them at a start that can write, when they are
  missing, as it makes missing homes. So disks from before this phase get them too. They are root's,
  `0755`.
- A file may hold several certificates. Text between them is allowed.
- Only files whose names end in `.pem` count. In `trusted` any other file is ignored. In `blocked` it
  is refused (5.2), because a block that does nothing must not look like one that works.
- **Blocked wins over trusted.** An authority is blocked by its public key, so it stays blocked when
  the same key comes in another certificate. A server's chain that contains a blocked key anywhere is
  refused, also if it leads to a trusted authority. The chain is what the server sends and the
  authority it leads to: NET13 in `docs/invariants.md` states what a block therefore does not reach.

There is no new tool **[call]**. On Sumi root cannot read another user's home, so `sudo cp` from a
home is refused. The manual shows `cat ca.pem | sudo tee /etc/certs/trusted/ca.pem`, and `sudo rm`
to remove one. The builder checks that `sudo` passes its input on, and otherwise shows the way
through `/tmp`.

### 5.2 Fail closed

The library refuses to make a configuration, and so no connection is made, when:
- `/sys/share/certs/trusted.pem` cannot be read or holds no certificate;
- `/etc/certs/trusted` or `/etc/certs/blocked` cannot be read. **Missing counts as this**, because a
  program cannot tell "no such folder" from "not in my view";
- any `.pem` file in them cannot be read, holds no certificate, or holds something broken: a
  certificate that does not decode or has no usable key, a NUL byte (so UTF-16), or a line that
  contains `-----`, `BEGIN CERTIFICATE` or `END CERTIFICATE` and is not part of a matching pair of
  `CERTIFICATE` markers. The message names the file. An empty file or a typing mistake must not
  unblock an authority;
- `blocked` holds anything whose name does not end in `.pem`, a folder too;
- the date is not known.

The file given to `--ca-cert` follows the same rules. With it `trusted.pem` and `/etc/certs/trusted`
are not read, so a fault in those does not stop it. `/etc/certs/blocked` is always read.

### 5.3 Who can see the files

Whoever is given the network is given the certificates:
- `only net` also keeps `/etc/certs`. `/sys` it keeps already. The files' modes protect them there,
  as in any other view.
- Terminals, console sessions and `sudo` see `/sys` and `/etc` already.
- A service that uses TLS lists `/sys` and `/etc` in its view. It cannot list `/etc/certs` alone:
  `init` refuses a path inside a folder that another service serves. No service uses TLS yet.

### 5.4 The library: `sumi-tls` [call]

A crate in `user-std/`, over `rustls` with `ring`.

- **`client_config() -> Result<Arc<rustls::ClientConfig>, Error>`** reads the files, applies the
  blocks and checks that the date is known. A program calls it once and shares the result. It does
  not notice later changes to the files.
- `client_config_with(roots: &Path)` trusts the authorities in one PEM file in place of
  `trusted.pem` and `/etc/certs/trusted`, for `fetch --ca-cert`. **What an admin blocked stays
  blocked [call].**
- It offers TLS 1.3 and 1.2, and nothing older.
- `Error` has a sentence for each case in 5.2. A helper turns a failed handshake into plain words:
  wrong name, unknown authority, blocked authority, expired, not valid yet.
- Because it returns `rustls`'s own type, a Rust library that takes a `ClientConfig` can use it.
- It uses `std`'s random numbers, which are the kernel's.
- It has no way to skip the check.

`ring` is kept in `third_party/ring` with our patch listed apart, so a new version is easy to take.
The other crates are ordinary pinned dependencies. All are on the Mac already.

### 5.5 `fetch`

- `https://HOST[:PORT][/PATH]`, port 443 by default. The rest of `fetch` stays as it is.
- **Redirects:** `http` to `https` is followed. `https` to `http` is refused with a message
  **[call]**: whoever controls the network could read or change the rest.
- **`--ca-cert=FILE`**, as in FreeBSD: trust only the authorities in this file, for this run.
- FreeBSD's `--no-verify-peer` and `--no-verify-hostname` are left out **[call]**. `--ca-cert`
  covers a private server without giving up the check. The manual lists the difference.
- **An early end:** TLS says when the sender is done. If a page of unknown length ends without that,
  `fetch` fails and removes what came. Over `http` it cannot tell, and that stays so.
- `-T` holds for the handshake too.

| Message | When |
|---|---|
| `fetch: HOST: the certificate is for another name (NAME)` | Wrong name |
| `fetch: HOST: the certificate is from an authority this system does not trust` | Unknown authority |
| `fetch: HOST: the certificate's authority is blocked in /etc/certs/blocked` | Blocked |
| `fetch: HOST: the certificate expired on DATE` | Expired |
| `fetch: HOST: the certificate is not valid before DATE` | Not valid yet |
| `fetch: HOST: the secure connection failed: WHY` | Any other TLS failure |
| `fetch: this system does not know the date, so it cannot check certificates` | Clock not set |
| `fetch: cannot use /etc/certs/blocked/FILE: WHY` | The files, 5.2 |

## 6. Speed

In the trial, 8 MiB over TLS between two programs on Sumi took about 3 s on both architectures.
Without TLS it took 0.1 s, and the encryption alone took under 0.1 s. So something waits. The
suspicion is that TCP holds back small packets until earlier ones are acknowledged. This is not
confirmed.

Part B finds the cause. If it is in `netd` or `std::net`, it is fixed there. If it is how a program
uses the connection, the library or its manual says what to do. **Aim:** 8 MiB over loopback in under
half a second on ARM with the Mac's own CPU.

## 7. Checks

**On the Mac:** the file rules of 5.1 and 5.2, each with a test, above all that a blocked key is
refused through a second trusted path, and that an empty file, a file with a misspelled marker and a
file with another name are refused in `blocked`; every message in 5.5; the redirects; an early end with and
without a length.

**In Sumi, both architectures**
- The clock: any program reads it, also with an empty view. Setting it without the authority is
  refused, as root too. The kernel's own tests cover "not yet" and "no date".
- The date is right in a desktop terminal and under `only net`.
- `fetch` against a test server in Sumi, with test certificates: a good page, and each refusal.
- An admin adds the test authority as the manual says, and `fetch` works without `--ca-cert`. The admin
  blocks it, and `fetch` refuses, also under `only net`.

QEMU's test network has no internet, so a real website is the owner's check:
`fetch -o - https://example.com/`.

**Size.** The trial program was 2 MB, and with it the login boot on x86 had 106,716 free frames, under
its limit of 107,000. The plan decides between a smaller test image and a new limit, and says why.

## 8. Rules to add to `docs/invariants.md`

1. Only a holder of the clock authority sets the wall clock, and only `clockd` is granted it.
2. A program never connects over TLS without having read what the admin blocked, nor, unless it was
   given its own list, what the admin added.
3. A blocked key is refused wherever it stands in a chain.
4. A view that is given the network for a person's programs (`only net`, terminals, sessions) holds
   `/etc/certs` too. A service that uses TLS keeps `/etc`.

## 9. Order of work

- **Part A** first, as a milestone of its own. It is a kernel interface and changes start-up, so it
  has the full reviews.
- **Part B** second: the library and files, then `fetch`, then speed, the guest checks and the
  manuals. It decides whom programs trust, so it has the full reviews too.

**Left to the builder:** the names inside the crates, how the test certificates are made, and how
the tasks are split.

## 10. What the check against the code changed

The owner approved the text before these changes. None of them changes a decision marked **[owner]**.

1. The clock has a third state, "no date" (4.1). Without it a dead clock battery would have cost
   `dispd` 10 seconds at each start.
2. `clockd` is in the first stage alone (4.2). A rescue entry would have been refused. A rule about
   optional paths gets one more exception for it.
3. The desktop's own path for the time goes (4.3).
4. `kurafsd` makes the two folders (5.1). A `/sys` sync touches no other volume, so existing disks
   would have refused all `https`.
5. TUBITAK keeps Mozilla's limit (5.1).
6. The way for an admin to add a file is not plain `sudo cp` (5.1).
7. `--ca-cert` does not get around a block (5.4).
8. "Read-only" is gone from 5.3: views have no such thing.
9. An empty file, a broken one or anything with another name in `blocked` is refused (5.1, 5.2). The first
   text would have let an empty file block nothing.
10. A service that uses TLS keeps `/etc`, not `/etc/certs` alone (5.3): `init` refuses the latter.
11. One more message, for TLS failures the table did not name (5.5).
12. A block has a limit (5.1, the end of "Blocked wins over trusted"). It goes by the key of an authority in the chain. If a
    trusted authority signed the same go-between key, its sites are still accepted until that key is
    blocked too.
13. More damaged files are refused (5.2): one with a NUL byte, or with `BEGIN CERTIFICATE` or
    `END CERTIFICATE` outside a pair.
14. `kurafsd` and `ramfsd` wait up to 4 s for the date. 4.3 keeps the old limit, 2 s, but `clockd` may
    take up to 3.2 s to set it.
