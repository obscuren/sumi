---
title: Use the network
description: See your connection, test it, download a page, and give one command the network or keep it away.
audience: users
subsystem: networking
topic: network-tools
status: current
verified_at: "7b6089816d59d4a351db4679db2cdcb0628aade7"
order: 10
sources:
  - user-std/tools/src/specs.rs
  - user-std/tools/src/net/
  - user-std/tools/src/ping.rs
  - user-std/tools/src/host.rs
  - user-std/tools/src/nc.rs
  - user-std/tools/src/fetch.rs
  - user-std/sumi-http/src/
  - user-std/tools/src/bin/net.rs
  - user-std/tools/src/bin/ping.rs
  - user-std/tools/src/bin/host.rs
  - user-std/tools/src/bin/nc.rs
  - user-std/tools/src/bin/fetch.rs
  - user-std/sumi-tls/src/
  - fude/src/narrow.rs
  - fude/src/builtins.rs
  - fude/src/sumi/launcher.rs
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - user-std/appd/src/files.rs
  - user/conf/policy.conf
---

# Use the network

You want to know whether this machine is connected, why a page does not
load, or how to get a file from another machine. Open a terminal, or log in
at a text console. Every command on this page runs there.

Looking at the network, testing it and downloading need no permission.
Changing a setting, or letting other machines connect to you, needs an
account in the `admin` group and your own password. Sumi asks for it in the
**admin box**. The system draws this box over the screen itself. It names the
program and says what the program wants to do. Read that first. If you were still
typing when the box came, wait half a second: until then no key counts for it. Type your
password and press **Enter** to allow it, or press **Esc** to stop. The command
then says `cancelled` and nothing has changed.

## See your connection

```sh
net
```

You should see something like this.

```text
net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s
      gateway 10.0.2.2  dns 10.0.2.3
      rx 120  tx 98  dropped 0  driver restarts 0
lo    up  127.0.0.1/8
pings: answered
settings: same as /etc/net.conf
```

`net0` is the network card. `lo` is the machine talking to itself. Look at
the first line.

- **An address**, such as `10.0.2.15/24`, means that this machine has one.
  Whether it reaches anything is what you test below. `dhcp` says the network
  handed the address out. `static` says it is a fixed one.
- **`no address yet, waiting for DHCP`** means that nothing on the network
  has given you an address so far. Wait a few seconds and run `net` again.
- **`down`** means that somebody took the card down, or that it has no
  link. `net up net0` brings back a card that was taken down.
- **No `net0` line** means that the machine has no network card, or that it
  is still starting.

If the command answers `no /svc/net here`, the program you ran it from has
no network. See [below](#give-one-command-the-network-or-keep-it-away).

## Find out why something does not connect

Go through these in order.

1. **Is there an answer from the network's router?** Take the gateway's
   address from `net`. If `net` shows no gateway, stop here: nothing beyond
   your own network can work until there is one.

   ```sh
   ping -c 3 10.0.2.2
   ```

   - `0.0% packet loss` means that the router answers.
   - `100.0% packet loss` means that no reply came. Go on with step 2, because
     some routers do not answer pings.
   - `No route to host` means that `net0` has no address, or no gateway for
     this one. Stop here too.

   Without `-c`, `ping` runs until you press **Ctrl+C**.

2. **Can the machine find names?**

   ```sh
   host example.com
   ```

   `example.com has address …` means that it can. `not found: 3(NXDOMAIN)`
   means that the name has no IPv4 address, so check how you spelled it.
   `no servers could be reached` points at the DNS servers. `net dns` lists
   them.

3. **Does the other machine take connections on that port?** Web servers
   use 443 for `https` and 80 for `http`. If step 2 failed, use an address in
   place of the name.

   ```sh
   nc -z example.com 443
   ```

   `succeeded!` means yes. If it says nothing, the answer is no. Add `-v`
   to be told why.

If step 3 succeeds, your connection is fine, whatever `ping` said. If only
step 2 failed, the DNS servers are the problem. If the router did not answer
and step 3 fails for every address you try, the connection to the router is
probably the problem.

## Download a page or a file

```sh
fetch https://example.com/notes.txt
```

Use an `https` address where the site has one. Nobody on the way can then read or
change the page, and Sumi checks that the site is the one you named. With `http`
neither is true.

The file lands in the folder you are in, as `notes.txt`. `fetch` then tells
you its size. An address with no file name, such as `https://example.com/`,
is saved as `fetch.out`. Use `-o` to choose a name, or `-o -` to read the
page in the terminal.

```sh
fetch -o plan.txt https://example.com/notes.txt
fetch -o - https://example.com/
```

> **Warning.** `fetch` replaces a file that has the same name, and does not
> ask first. The old file is gone once the new one is complete. Some `http`
> servers do not say how long a page is. If such a connection breaks off, `fetch`
> cannot tell, takes the part it got for the whole page, and replaces your
> file with it. With `https` it notices. Choose another name with `-o` if you
> want to keep both.

If `fetch` reports an error, the file you had is still there, unchanged. Press
**Ctrl+C** to stop a download. The unfinished file is removed.

- `ftp` addresses do not work.
- If a site sends you on to another address, `fetch` follows, but never from
  `https` to `http`. It then says `refused a redirect to http://…, which is not
  encrypted`. If you want that page all the same, fetch the address it names
  yourself. Anybody on the way can then read the page and change it.
- If a connection ends early, `fetch` may keep what came and tell you the
  file's name. Do not take that file for the whole one.
- A slow server is given up after 60 seconds of silence. There is no limit
  on a download that keeps moving, however slowly.

### When an https site is refused

An `https` site proves who it is with a *certificate*. An *authority* that this
system trusts must have signed it. If something is wrong, `fetch` stops before it
asks for the page, and names the site and the reason.

```text
fetch: example.com: the certificate expired on Fri 11 Dec 2026
```

**There is no way to skip this check.** If it fails, you may be talking to somebody
who only pretends to be the site. Do not use the site's `http` address instead:
anybody on the way could then change the page, and nothing would tell you.

| After the site's name, it says | What it means | What to do |
| --- | --- | --- |
| `the certificate is for another name (NAME)` | The site is `NAME`, not what you typed. | Check the spelling. If you typed a number such as `192.0.2.1`, use the name. If `NAME` is not the site you want, stop. |
| `the certificate is from an authority this system does not trust` | Nobody Sumi trusts vouches for this site. | For a public site, stop. For a site of your own organisation, ask an administrator to [add its authority](../../administration/networking/trusted-authorities.md). |
| `the certificate's authority is blocked in /etc/certs/blocked` | An administrator of this machine has refused it. | Ask them why. |
| `the certificate expired on DATE` | The site did not renew it in time, or this machine's date is wrong. | Run `date -u`. If the date is right, only the site can repair this. If it is wrong, tell an administrator. |
| `the certificate is not valid before DATE` | The site uses it too early. More often this machine's date is behind. | Run `date -u`. If it is wrong, tell an administrator. |
| `the secure connection failed: WHY` | Anything else, for example a server that ended the connection. | Try again later. Check that the address is really an `https` one. |

Dates in these messages are in UTC, as `date -u` shows it. `date` shows your own
time zone, so near midnight the day can differ.

Two messages name no site. They mean that this machine cannot check any site.
Give the whole line to an administrator.

- `this system does not know the date, so it cannot check certificates`
- `cannot use /etc/certs/…: …`, or another file's name. A file of certificates is
  missing or faulty. If it is the one you gave with `--ca-cert`, get a new copy
  from the person who gave it to you. If you started `fetch` with `only`, first see
  whether you named [`net`](#give-one-command-the-network-or-keep-it-away).

If somebody you trust gave you the file of an authority, you can use it for one
download. `fetch` then trusts only what is in that file. Never use a file that
came from the site that was refused, or in a message you did not expect. Whoever
made it could then pretend to be the site.

```sh
fetch --ca-cert=our-company.pem https://intranet.example/plan.txt
```

## Send text between two programs or machines

`nc` connects what you type to the other side. Try it on your own machine,
with two terminals.

1. In the first, wait for a connection.

   ```sh
   nc -l 127.0.0.1 7000
   ```

2. In the second, connect to it.

   ```sh
   nc -N 127.0.0.1 7000
   ```

3. Type a line in either one and press **Enter**. It appears in the other.
4. In the second, press **Ctrl+D** on an empty line. Both commands end.

If nobody connects, press **Ctrl+C** in the first terminal to stop waiting.

To send a file, let the listening side write it down.

1. In the first terminal, wait for the file. This replaces any `copy.txt` you
   have.

   ```sh
   nc -l 127.0.0.1 7000 > copy.txt
   ```

2. In the second, send it. Both commands end when all of it has been sent.

   ```sh
   nc -N 127.0.0.1 7000 < notes.txt
   ```

**From another machine.** Leave out `127.0.0.1` in the first command. Other
machines can then reach you on that port, so `nc` asks for your password.
It takes one connection, from whoever comes first, and says nothing about
who that is unless you add `-v`. Nothing `nc` sends is encrypted.

## Change a setting

Ask yourself first how you reach this machine. A wrong setting cuts every
connection to other machines. Each of these commands stands alone, and shows
the new state when it is done.

**Set a fixed address.** The numbers here are examples. Use the address,
gateway and DNS server that whoever runs your network gives you.

```sh
net static net0 192.168.1.9/24 gateway 192.168.1.1 dns 192.168.1.1
```

**Go back to what the network hands out.**

```sh
net dhcp net0
```

**Switch the card off.**

```sh
net down net0
```

**Switch it on again.**

```sh
net up net0
```

**Your change lasts until the machine restarts.** `net` then says
`changed since boot; net save keeps them`. If something does not work,
restart the machine and the old settings are back.

> **Warning.** `net save` ends that way back. It writes the settings that run
> now over the saved ones, and the machine starts with them from then on. If
> you save after `net down`, the card stays off at the next start, until you
> run `net up net0`. Test the network first.

Once it works, keep it.

```sh
net save
```

An administrator can read
[how the network gets its settings](../../administration/networking/network-settings.md)
for how to undo a saved change.

## Give one command the network, or keep it away

In Fude, Sumi's shell, `only` starts a command that can reach just what you
name. Use it for a program that you do not fully trust.

```sh
only . -- sort notes.txt
only net -- ping -c 1 10.0.2.2
only net ~/downloads -- fetch -o ~/downloads/notes.txt https://example.com/notes.txt
```

The first command gets this folder and no network. The second gets the
network and none of your files. The third gets both.

**What `net` gives.** The command can connect to other machines, look up
names and listen on `127.0.0.1`. It can also read `/etc/certs`, where the
administrators say whom to trust and whom not, so `https` works and their blocks
hold. It cannot ask for your password. So it
cannot listen where other machines reach it, or change a network setting,
even if you would have allowed it.

**What a command always keeps.** The system's own programs, the account
names, and the terminal it runs in. A file that you hand it with `<` or `>`
works too.

Without `net`, a network tool fails. `ping` says that there is no network.

```text
ping: no /svc/net here
```

`host` says `;; no servers could be reached` instead. `nc` and `fetch` say
`Host name lookup failure` if you gave them a name. For an `https` address `fetch`
says `cannot use /etc/certs/trusted: …`, because it cannot see that folder
either.

`reach` shows what a command would get, and does not run it.

```sh
reach only net -- ping
```

```text
ping: ◇ /bin /boot /etc/certs /svc/accounts /svc/dns /svc/net /sys +terminal  (only net)
```

The `◇` marks a command that `only` or a rule limits. After it comes all that
the command can reach, and in brackets what limits it. In a desktop terminal
`/boot` is not on the list, because the terminal does not have it.

**Every time.** `always` makes a rule for a command. Put it in
`~/.config/fude/init` to have it in every new shell. `always` alone lists
your rules, and `always -r` removes one. An `only` that you type counts
instead of the rule, and Fude says so.

```sh
always ping = net
always -r ping
```

Some things to know.

- A folder that you name must exist. Otherwise the command does not run.
- An `only` inside another can take away, never add. A folder that the
  outer one does not give is left out, and you are told. The network stays
  only if both name `net`.
- `only` works on programs, not on the shell's own commands such as `cd`.
- **Programs inherit.** Programs that you run from a terminal have the
  terminal's network. That includes graphical ones such as Doom. Apps
  that you open from the desktop, or with `open`, do not have the network.
  Of the apps opened that way, only a terminal window has it.

## Exact options and messages

[Network commands](../../reference/networking/network-commands.md) lists every
option, message and exit code of these tools. `net --help` and the same for
the others print a short version.

This page was checked against the tools' source and tests. Test boots of
22 December 2026 ran `net`, `ping`, `host`, `nc`, `fetch`, `only` and
`reach` on both x86 and ARM machines, against servers of their own. None of
them reached the internet, and the exact lines on this page were not all
typed there. A picture of the admin box is still missing here.

`https`, and `/etc/certs` under `only net`, are newer. They ran in test boots of 23
December 2026, on both x86 and ARM machines, against a server in the machine
itself. It showed each message of the table above except the last. No real website
was contacted.
