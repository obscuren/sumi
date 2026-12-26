---
title: Decide whom programs trust for https
description: Add, remove and block certificate authorities, check that a block works, and find out why https refuses every site.
audience: administration
subsystem: networking
topic: trusted-authorities
status: current
verified_at: "51f55d2891c097a5fd9eba06ec61fd8aff75888a"
order: 40
sources:
  - user-std/sumi-tls/src/
  - user-std/tools/src/fetch.rs
  - user-std/sumi-http/src/
  - user-std/tools/src/bin/fetch.rs
  - user-std/llmd/src/worker.rs
  - user-std/tools/src/bin/tee.rs
  - user-std/tools/src/bin/sudo.rs
  - crates/sumi-kurafs-serve/src/certs.rs
  - crates/sumi-kurafs-serve/src/tests/certs.rs
  - user-std/kurafsd/src/mount.rs
  - fude/src/narrow.rs
  - third_party/mozilla-certs/SUMI.md
  - third_party/mozilla-certs/trusted.pem
---

# Decide whom programs trust for https

When a program connects to an `https` site, the site shows a certificate. An
*authority* has signed it, and so vouches that the site is who it says. Sumi
trusts the authorities that Mozilla trusts for websites. As an administrator
you can add one, for example your organisation's own, and block one.

| Path | What it holds | Who changes it |
| --- | --- | --- |
| `/sys/share/certs/trusted.pem` | Mozilla's list | Only a new version of the system |
| `/etc/certs/trusted/` | The authorities you add | You, through `sudo` |
| `/etc/certs/blocked/` | The authorities you block | You, through `sudo` |

Sumi makes the two folders when it starts. A block wins over everything else.

## Before you change anything

**Prerequisites.** An account in the `admin` group, a terminal or a console
session, and the authority's certificate as a PEM file. That is a text file with
the line `-----BEGIN CERTIFICATE-----`. If you have another form, convert it on
another machine. With OpenSSL: `openssl x509 -inform der -in ca.cer -out ca.pem`.

**Who is affected.** Every user, and every program that uses Sumi's TLS library.
`fetch` reads these files each time it runs. `llmd`, the service that asks
[language models](../assistant/setting-up-models.md), reads them again at each
question to an `https` server. Another program reads them when it sets up its TLS
configuration. If it keeps that configuration, it does not notice a change until it is
started again.

> **Warning: a file in `trusted` can vouch for any site.** This holds for *any*
> certificate you put there, also for one that belongs to a single server.
> Whoever has its key can pretend to be any site, to every user of this machine.
> Its expiry date is not checked either, so it counts until you remove the file.
> Add only what you would trust with everything. For one download, use
> [`fetch --ca-cert`](../../reference/networking/network-commands.md#fetch)
> instead.

> **Warning: one bad file stops all `https`.** If a file in one of the folders is
> faulty, programs refuse every `https` site, for every user. A mistake must not
> quietly undo a block. Test right after each change.

**Check the starting state.**

```sh
ls -l /etc/certs/trusted /etc/certs/blocked
fetch -o - https://example.com/
```

The second command should print a page. Stop if it does not, and look under
[When https refuses every site](#when-https-refuses-every-site) first.

## Add an authority

1. Compare the certificate's fingerprint with one you got from its owner in
   another way, for example by phone. Sumi has no tool that shows a fingerprint. Use
   another machine: `openssl x509 -in ca.pem -noout -fingerprint -sha256`.
2. Look which names are taken. `tee` replaces a file of the same name without
   asking, and the authority in it is then gone.

   ```sh
   ls /etc/certs/trusted
   ```

3. Go to the folder with the file and copy it. Choose a name that is not there yet
   and says whose it is. It must end in `.pem`, in small letters. Any other file
   in `trusted` is ignored.

   ```sh
   cat ca.pem | sudo tee /etc/certs/trusted/our-company.pem
   ```

   The admin box asks for your password. `tee` also prints the certificate.
   Plain `sudo cp` does not work from a home: a program that `sudo` starts
   cannot read a person's files.
4. Connect to a site that uses it, as an ordinary user.

   ```sh
   fetch -o - https://intranet.example/
   ```

If `cat` cannot find the file, `tee` still makes an empty one, and that stops all
`https`. Remove it, or repeat the command with the right name.

## Remove an authority

```sh
sudo rm /etc/certs/trusted/our-company.pem
```

This undoes an addition. It does not touch Mozilla's list. To stop trusting an
authority of that list, block it.

## Block an authority

Programs then refuse every site for which only this authority vouches, directly
or through others. Check first which sites your users need. A site that another
trusted authority vouches for as well can still be accepted. See
[what a block covers](#what-a-block-covers).

**One organisation can have several authorities, each with its own key.** DigiCert
has several in Mozilla's list, for example. It can also own some that have another
name, so looking for its name is not enough: ask the organisation, or look it up. To
stop trusting the organisation, block every one of them.

**Use one file for each authority.** A file without a certificate is refused, so
you notice if the only one in it is broken.

1. Note every authority that you want to block. If you have the certificates of all
   of them as files, go to step 3. Otherwise find them by name in Mozilla's list. Read
   the whole list.

   ```sh
   grep -nE '# Name:|END CERTIFICATE' /sys/share/certs/trusted.pem
   ```

   Each line starts with its number. An authority goes from its `# Name:` line to
   the `END CERTIFICATE` line after it, also the last one in the list. Suppose
   yours goes from line 1000 to line 1038.
2. Copy these lines to a file. The first number is the last line, the second is
   how many.

   ```sh
   head -n 1038 /sys/share/certs/trusted.pem | tail -n 39 > bad.pem
   cat bad.pem
   ```

   Check that it shows the right name, one `BEGIN CERTIFICATE` line and one
   `END CERTIFICATE` line.
3. Look which names are taken. `tee` replaces a file of the same name without
   asking. That undoes the block in it, and nothing says so.

   ```sh
   ls /etc/certs/blocked
   ```

   Copy the file into the folder, under a name that is not there yet.

   ```sh
   cat bad.pem | sudo tee /etc/certs/blocked/bad-authority.pem
   ```

   If `cat` cannot find the file, `tee` still makes an empty one, and that stops all
   `https`. Remove it, or repeat the command with the right name.

   Repeat steps 2 and 3 for each other authority of the organisation, with a new
   name each time.
4. **Check that the block works.** Connect to a site whose certificate comes from
   this authority. Do this for each authority that you blocked.

   ```sh
   fetch -o - https://site.example/
   ```

   It must say this:

   ```text
   fetch: site.example: the certificate's authority is blocked in /etc/certs/blocked
   ```

   If the page comes, the site uses another authority, perhaps one of the same
   organisation, or the file holds the wrong certificate, or a second authority
   vouches for the site too. Compare the file with the site's certificates on
   another machine.
5. Connect to a site that uses another authority. The page must come. If it does,
   every file in `blocked` could be read.

**Both checks can pass although you left out an authority of the organisation.**
Compare what you blocked with your notes from step 1. For files copied from
Mozilla's list:

```sh
grep '# Name:' /etc/certs/blocked/*.pem
```

To undo a block, remove its file with `sudo rm`.

### What a block covers

Sumi blocks the authority's *key*, in whatever certificate it comes, such as a
renewed one. It refuses a site in two cases: one of the certificates that the site
sends has this key, or no authority that is still trusted vouches for the site.

**A site can have a second way.** Authorities often sign sites through an
*intermediate* authority, and two authorities can have signed the same
intermediate. If you block one of them and still trust the other, the
intermediate's sites can still be accepted. To refuse them too, block the
intermediate as well, in a file of its own. Every site that uses it is then
refused. You can get its certificate on another machine:

```sh
openssl s_client -connect site.example:443 -servername site.example -showcerts < /dev/null
```

This prints the certificates that the site sends. The first is the site's own, and
the intermediate's usually comes next. Copy that one to a file, with its
`BEGIN CERTIFICATE` and `END CERTIFICATE` lines, and go on at step 3.

Also:

- A block holds for authorities you added too, and `fetch --ca-cert` does not get around
  it.
- It holds under Fude's `only net`.
- A certificate that has also expired can be reported as expired. The site
  is refused either way.

> **Warning.** Bringing the whole disk back to an older point
> ([a pool rewind](../kurafs/independent-recovery.md#decide-whether-to-change-the-source))
> also brings back the older `/etc`, and nothing says so. The blocks you made since
> then are gone. An authority that you removed from `trusted` since then is back,
> and can vouch for any site again. Look at both folders afterwards.

## When https refuses every site

The message names the file or folder. Only the first fault is reported, so try
again after each repair.

```text
fetch: cannot use /etc/certs/blocked/bad-authority.pem: it holds no certificate
```

| After the path, it says | What is wrong | What to do |
| --- | --- | --- |
| `it holds no certificate` | The file is empty, or is not PEM | Copy it again, or remove it |
| `line N: expected -----BEGIN CERTIFICATE----- and …, in pairs` | A misspelled or missing marker line, or another kind of PEM block, such as a key | Copy it again. Text around a certificate must not contain `-----`, `BEGIN CERTIFICATE` or `END CERTIFICATE`. |
| `the last certificate has no end` | The file was cut off | Copy it again |
| `line N: the certificate before it cannot be read` | The certificate is damaged | Copy it again |
| `line N: a NUL byte, so this is no plain text (UTF-16?)` | It was saved as UTF-16, as some Windows programs do | Save it as plain text |
| `a certificate in it has no public key` | Its key cannot be found | Get the certificate again |
| `its name does not end in .pem` | Something else is in `blocked`, a folder or a copy such as `x.pem.old` | Rename or remove it |
| Another reason, with a file's name | The file cannot be read, for example because of its mode | `sudo chmod 644` and its path |
| Another reason, with a folder's name | The folder is missing or cannot be read | See below |

**A missing folder.** Sumi makes missing folders at each start, if the disk can be
written. Look for the reason on a console, with `bootlog | grep 'certificate folders'`. A disk
that is too full has no room for them. Each start then tries again, and each try
can delete the oldest [automatic version](../../kura.md) of a home. Make room and
restart. A disk that an older Sumi made has no folders until Sumi has started
with it writable once. If it starts read-only, `https` refuses every site.

**A program's own view.** A program that cannot see `/etc/certs` gets the same
error although the folder is there. Under Fude's `only`, name `net`. A service needs
all of `/etc` and `/sys` in its `ns` line. `init` does not accept `/etc/certs`
alone.

**No date.** `this system does not know the date, so it cannot check certificates`
means that the hardware clock gave none. See
[Date and time](../README.md#date-and-time). If the date is known but wrong, sites
are refused as expired or not valid yet.

**`/sys/share/certs/trusted.pem`** is part of the sealed system, so no file in
`/etc` helps. If only one program or service names it, that one probably has no
`/sys` in its view. Try `fetch` in a terminal. If `fetch` names it too, the system
itself may be damaged.

## Mozilla's list

The list comes with the system and changes only with a new version of it. Nothing
updates it in between. If you cannot wait, block the authority yourself.

- `grep '# Name:' /sys/share/certs/trusted.pem` shows who is in it. The line
  below each name in the file has the certificate's SHA-256 fingerprint.
- Mozilla trusts one authority, TUBITAK, for names under `.tr` only. Sumi does the
  same.
- Mozilla also stops trusting what some authorities issue after a certain day.
  **Sumi does not know those days**, and goes on trusting such certificates.
- Sumi does not ask whether a certificate was revoked.

Whoever builds the system updates the list as
[its notes](../../../third_party/mozilla-certs/SUMI.md) describe.

## Evidence and limits

The rules for the files, the blocks and the messages are checked on the host in
`user-std/sumi-tls/src/tests/`, with test certificates and servers on the same
machine. That the folders are made is checked in
`crates/sumi-kurafs-serve/src/tests/certs.rs`. See NET12 to NET14 in the
[invariants](../../invariants.md#18-network-phase-11).

In test boots of 23 December 2026, on x86 and ARM, an administrator added a test
authority with `cat … | sudo tee` and then blocked it. `fetch` accepted the test
server and then refused it, also with `--ca-cert` and under `only net`. The other
commands on this page were not typed on Sumi, no file was faulty, and no real
website was contacted.

## Related

- [Use the network](../../users/networking/network-tools.md#when-an-https-site-is-refused),
  what a person sees and can do
- [`fetch`](../../reference/networking/network-commands.md#fetch), every message
- [Connect over TLS](../../developers/networking/std-net.md#connect-over-tls), for
  programs
- [Networking overview](../../subsystems/networking/README.md)
