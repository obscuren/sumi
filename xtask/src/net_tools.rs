//! The guest checks of the network tools (phase 11 milestone 4, Task 12): `net`, `ifconfig`,
//! `ping`, `host`, `nc` and `fetch`, run as a person runs them. Every line awaited here is one
//! the tools themselves write (`user-std/tools/src`), and [`tests`] keeps it so.
//!
//! - **The login boot** ([`login_steps`]) types the tools into `sessiontest`, which answers with
//!   each line a program wrote and how it ended: what they say of the network card, the changes
//!   behind the admin box, and one connection of each kind.
//! - **The boot `fude-net`** ([`FUDE`]) has what needs a shell: files, pipes, jobs and keys. Its
//!   two scripts (`user/testprogs/scripts`) compare what `fetch` and `nc` did in the guest,
//!   where the files are, and say what went wrong before they fail the boot.
//!
//! The other sides are `httpfake`, `ncpeer`, for `https` `tlsfake`, and for `ask`, which `fude-net`
//! has too, `llmfake` in the guest, and the host's web server ([`crate::net::HostServer::http`]),
//! which only the login boot reaches. `asktest` asks `llmfake` too, through `llmd`, for what `ask`
//! cannot show.

use crate::qemu::{Protected, Step};

/// Seconds a tool may take for each line awaited of it, and to end, so a wrong answer fails the
/// boot while it is among its last lines. The tools' own waits here are shorter, but for
/// `fetch`'s, 60 s where no `-T` gives another: if a server never answers it, the boot may fail
/// on this limit before `fetch` says that it timed out.
const ANSWER_S: u64 = 60;

/// The fixture accounts' password, for the admin box.
const PASSWORD: &str = "sumi-test-password\n";

/// The lines of the login boot's session for the tools.
pub fn login_steps() -> Vec<Step<'static>> {
    let mut s = Session::default();
    // `net down` would take the card from under each.
    s.steps.extend([
        Step::Await {
            tag: "netcheck",
            text: "netcheck: done",
        },
        Step::Await {
            tag: "dnscheck",
            text: "dnscheck: done",
        },
        Step::Await {
            tag: "stdnet",
            text: "stdnet: done",
        },
        TLSFAKE_READY,
    ]);
    s.card();
    s.connections();
    s.secure();
    s.changes();
    s.steps
}

/// Lines typed into `sessiontest`, and its answers.
#[derive(Default)]
struct Session {
    steps: Vec<Step<'static>>,
}

impl Session {
    /// Types `line`; `answers` must come, in order. `sessiontest` begins each with the
    /// program's name and says at last how it ended, so a failed step shows both.
    fn run(&mut self, line: &'static str, answers: &[&'static str]) {
        self.steps.push(Step::Type(line));
        self.answers(answers);
    }

    /// [`Session::run`] of a command that asks for `action`, which the person grants.
    fn granted(&mut self, line: &'static str, action: &'static str, answers: &[&'static str]) {
        self.ask(line, action);
        self.answers(answers);
    }

    /// [`Session::granted`] of a change to `net0`. `did` is what `netd` logs before `net`
    /// shows the result, which can be what it showed before the change.
    fn change(&mut self, line: &'static str, did: &[&'static str], answers: &[&'static str]) {
        self.ask(line, "net.configure net0 for test: granted (password)");
        for text in did {
            self.steps
                .extend([LIMIT, Step::Expect { tag: "netd", text }]);
        }
        self.answers(answers);
    }

    /// Types `line` and, in the box it brings up, the password: `action` is granted.
    fn ask(&mut self, line: &'static str, action: &'static str) {
        self.steps.extend([
            Step::Type(line),
            LIMIT,
            BOX,
            Step::Secret(Protected(PASSWORD)),
            LIMIT,
            Step::Expect {
                tag: "privd",
                text: action,
            },
        ]);
    }

    fn answers(&mut self, answers: &[&'static str]) {
        for text in answers {
            self.steps.extend([LIMIT, out(text)]);
        }
    }

    /// The card as DHCP set it up, and pings through it.
    fn card(&mut self) {
        self.run(
            "net\n",
            &[
                "net  net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease ",
                "net  settings: same as /etc/net.conf",
                "net ended (exit code: 0)",
            ],
        );
        self.run(
            "ifconfig net0\n",
            &[
                "ifconfig  net0: flags=<UP> mtu 1500",
                // A tab, as the log shows it.
                r"ifconfig  \x09inet 10.0.2.15 netmask 0xffffff00 broadcast 10.0.2.255",
                "ifconfig ended (exit code: 0)",
            ],
        );
        self.run(
            "ping -c 2 10.0.2.2\n",
            &[
                "ping  2 packets transmitted, 2 packets received, 0.0% packet loss",
                "ping ended (exit code: 0)",
            ],
        );
        // The machine's own address: rulings R3 and R7.
        self.run(
            "ping -c 1 10.0.2.15\n",
            &[
                "ping  1 packets transmitted, 1 packets received, 0.0% packet loss",
                "ping ended (exit code: 0)",
            ],
        );
    }

    /// Names and connections: the host's web server, which `/etc/hosts` has as `web.test`, the
    /// services on loopback, and a name that `dnsfake` says there is none of.
    fn connections(&mut self) {
        self.run(
            "host web.test\n",
            &[
                "host  web.test has address 10.0.2.101",
                "host ended (exit code: 0)",
            ],
        );
        // The services' sockets are open, and are not this session's to see.
        self.run(
            "net sockets\n",
            &["net  no open sockets", "net ended (exit code: 0)"],
        );
        self.absent();
        // The first packet to this machine, right after a ping that nothing answered.
        self.run(
            "fetch -o - http://web.test/hello\n",
            &["fetch  sumi fetch ok", "fetch ended (exit code: 0)"],
        );
        self.run(
            "nc -z -v 127.0.0.1 80\n",
            &[
                "nc  Connection to 127.0.0.1 80 port [tcp/*] succeeded!",
                "nc ended (exit code: 0)",
            ],
        );
        self.run(
            "nc -z -v 127.0.0.1 81\n",
            &[
                "nc  nc: connect to 127.0.0.1 port 81 (tcp) failed: Connection refused",
                "nc ended (exit code: 1)",
            ],
        );
        // As OpenBSD's: `-z` alone says it too. The run before said that a port is closed, so no
        // line of its own is taken for this one's.
        self.run(
            "nc -z 127.0.0.1 80\n",
            &[
                "nc  Connection to 127.0.0.1 80 port [tcp/*] succeeded!",
                "nc ended (exit code: 0)",
            ],
        );
        self.run(
            "nc -l 127.0.0.1 7000\n",
            &["nc  hello from ncpeer", "nc ended (exit code: 0)"],
        );
        self.run(
            "host nx.test\n",
            &[
                "host  Host nx.test not found: 3(NXDOMAIN)",
                "host ended (exit code: 1)",
            ],
        );
    }

    /// `https`, against `tlsfake`: the good page, and what is said of each fault, by `fetch` and
    /// by the server, which `fetch` tells why it refuses it. The addresses in the URLs are
    /// numbers, so no name is looked up. The last is the good page again, for one who was not
    /// told of its authority.
    fn secure(&mut self) {
        const FAILED: &str = "fetch ended (exit code: 1)";
        const UNKNOWN: &str = "fetch  fetch: 127.0.0.1: the certificate is from an authority this \
                               system does not trust";
        self.run(
            "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8443/hello\n",
            &["fetch  sumi tls ok", "fetch ended (exit code: 0)"],
        );
        self.refused(
            "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8444/hello\n",
            &[
                "fetch  fetch: 127.0.0.1: the certificate is for another name (sumi.tr)",
                FAILED,
            ],
            "tlsfake: 8444: no request: received fatal alert: BadCertificate",
        );
        self.refused(
            "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8445/hello\n",
            &[UNKNOWN, FAILED],
            "tlsfake: 8445: no request: received fatal alert: UnknownCA",
        );
        self.refused(
            "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8446/hello\n",
            &[
                "fetch  fetch: 127.0.0.1: the certificate expired on Fri 1 Jan 2021",
                FAILED,
            ],
            "tlsfake: 8446: no request: received fatal alert: CertificateExpired",
        );
        self.refused(
            "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8447/hello\n",
            &[
                "fetch  fetch: 127.0.0.1: the certificate is not valid before Fri 1 Jan 2190",
                FAILED,
            ],
            "tlsfake: 8447: no request: received fatal alert: CertificateExpired",
        );
        // Into a file, which goes again: nothing said that the page was whole.
        self.run(
            "fetch --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8448/hello\n",
            &[
                "fetch  fetch: https://127.0.0.1:8448/hello: ended early, after 12 bytes; hello \
                 was removed",
                FAILED,
            ],
        );
        self.refused(
            "fetch -o - https://127.0.0.1:8443/hello\n",
            &[UNKNOWN, FAILED],
            "tlsfake: 8443: no request: received fatal alert: UnknownCA",
        );
    }

    /// [`Session::run`] of a `fetch` that refuses the server, which logs `alert`: before `fetch`'s
    /// own lines or after them, so it is awaited last.
    fn refused(&mut self, line: &'static str, answers: &[&'static str], alert: &'static str) {
        self.run(line, answers);
        let (tag, text) = ("tlsfake", alert);
        self.steps.extend([LIMIT, Step::Await { tag, text }]);
    }

    /// A ping to an address nobody has: its requests are lost, and none is refused, though ten
    /// are more than an echo socket holds (invariant NET11). It takes 10 s: `ping` sends no
    /// faster than one a second, and waits 1 s for the last.
    fn absent(&mut self) {
        let (tag, text) = ("checker", "ping: sendto: ");
        self.steps.push(Step::Forbid { tag, text });
        self.run(
            "ping -c 10 -W 1000 10.0.2.99\n",
            &[
                "ping  10 packets transmitted, 0 packets received, 100.0% packet loss",
                "ping ended (exit code: 2)",
            ],
        );
        self.steps.push(Step::Allow { tag, text });
    }

    /// The changes, each granted in the admin box. `net save` comes after `net down` and again
    /// after `net up`: down and up again alone would leave it nothing to save.
    ///
    /// The fixed address comes last, and is not saved: `net dhcp` brings back the address and the
    /// lease, but not the DNS server that `/etc/net.conf` sets by hand
    /// ([`crate::image::LOGIN_NET_CONF`]), which no setting of `net`'s can name with DHCP. The
    /// file keeps it for the next start, and nothing after these steps asks for a name.
    fn changes(&mut self) {
        const DOWN: &str = "net  net0  down  52:54:00:12:34:56";
        const UP: &str = "net  net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease ";
        const CHANGED: &str = "net  settings: changed since boot; net save keeps them";
        const SAME: &str = "net  settings: same as /etc/net.conf";
        const ENDED: &str = "net ended (exit code: 0)";
        const SAVED: &str = "netd: settings saved to /etc/net.conf";
        const LEASE: &str = "netd: net0 lease 10.0.2.15/24 ";
        const FIXED: &str = "net  net0  up  52:54:00:12:34:56  10.0.2.15/24  static";
        self.change("net down net0\n", &[], &[DOWN, CHANGED, ENDED]);
        // `netd` answers before it logs this, so the line may come after `net`'s own.
        self.steps.extend([
            LIMIT,
            Step::Await {
                tag: "netd",
                text: "netd: net0 taken down",
            },
        ]);
        self.run(
            "ping -c 1 10.0.2.2\n",
            &[
                "ping  ping: sendto: No route to host",
                "ping  1 packets transmitted, 0 packets received, 100.0% packet loss",
                "ping ended (exit code: 2)",
            ],
        );
        self.change("net save\n", &[SAVED], &[DOWN, SAME, ENDED]);
        self.change(
            "net up net0\n",
            &["netd: net0 taken up", LEASE],
            &[UP, CHANGED, ENDED],
        );
        self.change("net save\n", &[SAVED], &[UP, SAME, ENDED]);
        self.change(
            "net renew net0\n",
            &["netd: net0 renewing its DHCP lease", LEASE],
            &[UP, SAME, ENDED],
        );
        self.run("net\n", &[UP, SAME, ENDED]);
        self.granted(
            "net sockets -a\n",
            "net.sockets  for test: granted (password)",
            &["  udp  127.0.0.1:53", ENDED],
        );
        // With no gateway there is no way out, and that is said at once. QEMU's DHCP names no
        // gateway in these boots either (`restrict=on`), so it is `net`'s line and `netd`'s that
        // show the fixed address, not the ping.
        self.change(
            "net static net0 10.0.2.15/24\n",
            &[],
            &[FIXED, CHANGED, ENDED],
        );
        // As for `net down`: it may come after `net`'s own lines.
        self.steps.extend([
            LIMIT,
            Step::Await {
                tag: "netd",
                text: "netd: net0 reconfigured",
            },
        ]);
        self.run(
            "ping -c 1 8.8.8.8\n",
            &[
                "ping  ping: sendto: No route to host",
                "ping  1 packets transmitted, 0 packets received, 100.0% packet loss",
                "ping ended (exit code: 2)",
            ],
        );
        self.change("net dhcp net0\n", &[LEASE], &[UP, CHANGED, ENDED]);
        self.run("net\n", &[UP, CHANGED, ENDED]);
    }
}

const fn out(text: &'static str) -> Step<'static> {
    Step::Expect {
        tag: "checker",
        text,
    }
}

const LIMIT: Step<'static> = Step::Within(ANSWER_S);

/// What `ncpeer` says for each connection of `scripts/nc.sh`: three to its sink, one both ways.
const SINK_DONE: &str = "ncpeer: sink: 163840 bytes, all right";
const BOTH_DONE: &str = "ncpeer: both ways: 163840 bytes, all right";

/// Seconds that an answer that is broken off may take to give its place back. It takes
/// milliseconds; what frees a place late takes `netd`'s 30 s for a closed connection, or minutes.
const FREED_S: u64 = 10;

const TLSFAKE_READY: Step<'static> = Step::Await {
    tag: "tlsfake",
    text: "tlsfake: ready",
};

const BOX: Step<'static> = Step::Expect {
    tag: "dispd",
    text: "prompt on 2",
};

/// The command lines of the boot `fude-net`, typed as `shelltest` into Fude; all of it is on
/// loopback. In `/tmp`, whose `*.out` files `checker` logs.
///
/// 1. What `fetch` leaves of files that were there, in `/tmp` and in the home
///    (`scripts/fetch.sh`).
/// 2. Much data through `fetch` and `nc` (`scripts/nc.sh`); `ncpeer` says what it got.
/// 3. `nc -l` on every address needs a grant. Cancelled, it says so. Granted, it listens: its
///    grant is not listed any more, its socket is, and a second `nc` gets through.
/// 4. When the other side of `nc -l` ends, the prompt is back though no input ended, and the
///    next line reaches the shell whole.
/// 5. Ctrl+C on `ping`: the statistics, once, and the exit code of a run with replies.
/// 6. Fude's `only`: `net` gives a program sockets, names and the admin's certificates, a folder
///    alone gives none of them, and `reach` says what `net` keeps. `/svc/privilege` is not among it, so `nc -l` on every
///    address is refused with no admin box.
/// 7. Ctrl+C on `fetch`, once a part of the page is in its file: it says so, fails, and the file
///    is gone.
/// 8. 8 MiB over `https`, whole. `tlsfake` logs how long they took: as a server sends them, and
///    with `set_nodelay(true)`.
/// 9. An admin adds an authority with `sudo tee`, as the manual says, and then blocks it. `fetch`
///    follows both, also under `only net`, and `--ca-cert` does not get around the block. Here and
///    not in the login boot: `sessiontest` has neither pipes nor `only`.
/// 10. `ask`, through `llmd`, of `llmfake`: whole answers, one whose letters are cut in two, a
///    piped question, an answer that breaks off, a server with a bad certificate, an address that
///    may not be used, and a view without `/svc/llm`. Ctrl+C on an answer without an end, between
///    its lines and in a silence, frees its place. The awaited line of `llmd`'s shows that, and not
///    the answer to the next question: a user has two places. A question that the
///    server refuses before it has read it gets the refusal. A model whose name `llmd` first has to
///    ask for answers like any other, and the settings of its entry reach the server.
///
///    `ask` shows that it waits on a terminal only. `ask -c` sends the last question of the terminal
///    and its answer along. The file that has them is private, and another terminal has none.
///
///    `ask -l` has the reason of the entry that cannot be used. Two answers of one user come at once,
///    and a third is refused. When one of the two has ended, the next question is answered. `asktest`
///    (`user-std/llmfake/src/bin/asktest.rs`) stops an answer in its silence, from another thread.
///    Then an administrator moves the model: `asktest`, which read the list before that and asks
///    after it, is told so, and the question goes nowhere.
pub const FUDE: &[Step] = &[
    // The peers' failures, from before the login on ([`crate::NET_PEERS_FAIL_ON`]).
    Step::Forbid {
        tag: "httpfake",
        text: "httpfake: FAIL ",
    },
    Step::Forbid {
        tag: "ncpeer",
        text: "ncpeer: FAIL ",
    },
    Step::Forbid {
        tag: "tlsfake",
        text: "tlsfake: FAIL ",
    },
    Step::Forbid {
        tag: "llmfake",
        text: "llmfake: FAIL ",
    },
    Step::Forbid {
        tag: "init",
        text: "httpfake crashed",
    },
    Step::Forbid {
        tag: "init",
        text: "ncpeer crashed",
    },
    Step::Forbid {
        tag: "init",
        text: "tlsfake crashed",
    },
    Step::Forbid {
        tag: "init",
        text: "llmfake crashed",
    },
    Step::Type("cd /tmp; pwd > n01.out\n"),
    LIMIT,
    out("n01.out: /tmp"),
    // 1.
    Step::Type("fude /sys/share/test/net/fetch.sh /tmp > n02.out 2>&1\n"),
    LIMIT,
    out("n02.out: /tmp/net-check: replaced a file of mode 600"),
    LIMIT,
    out("n02.out: /tmp/net-check: replaced a file of mode 444"),
    LIMIT,
    out("n02.out: /tmp/net-check: a cut chunked page changed nothing"),
    LIMIT,
    out("n02.out: /tmp/net-check: a silent server changed nothing"),
    LIMIT,
    out("n02.out: /tmp/net-check: a page that ended early is kept beside the old one"),
    LIMIT,
    out("n02.out: /tmp/net-check: no file for a 404 or a missing https server"),
    Step::Type("fude /sys/share/test/net/fetch.sh ~ > n03.out 2>&1\n"),
    LIMIT,
    out("n03.out: /home/shelltest/net-check: replaced a file of mode 600"),
    LIMIT,
    out("n03.out: /home/shelltest/net-check: replaced a file of mode 444"),
    LIMIT,
    out("n03.out: /home/shelltest/net-check: a cut chunked page changed nothing"),
    LIMIT,
    out("n03.out: /home/shelltest/net-check: a silent server changed nothing"),
    LIMIT,
    out("n03.out: /home/shelltest/net-check: a page that ended early is kept beside the old one"),
    LIMIT,
    out("n03.out: /home/shelltest/net-check: no file for a 404 or a missing https server"),
    // 2.
    // Three lines of the sink, and one of both ways at any place among them. Each has its own thread
    // in `ncpeer`, and the script does not wait for them: `nc` ends once all is written, and `netd`
    // still sends the rest. So the last sink can be done before both ways is.
    Step::InOrder(&[("ncpeer", SINK_DONE); 3]),
    Step::Seen {
        tag: "ncpeer",
        text: BOTH_DONE,
    },
    Step::Type("fude /sys/share/test/net/nc.sh > n04.out 2>&1\n"),
    LIMIT,
    out("n04.out: fetched 163840 bytes by length, and sent them"),
    LIMIT,
    out("n04.out: fetched 163840 bytes in chunks, and sent them"),
    LIMIT,
    out("n04.out: 163840 bytes went both ways at once"),
    LIMIT,
    out("n04.out: 8192 bytes in datagrams came back"),
    // 3.
    Step::Type("nc -l 7000 2> n05.out; echo $? > n06.out\n"),
    LIMIT,
    BOX,
    Step::Monitor("sendkey esc"),
    LIMIT,
    Step::Expect {
        tag: "privd",
        text: "net.listen tcp:7000 for shelltest: cancelled",
    },
    LIMIT,
    out("n05.out: nc: listen on 0.0.0.0 port 7000 (tcp) failed: cancelled"),
    LIMIT,
    out("n06.out: 1"),
    Step::Type("nc -v -l 7001 > n07.out 2>&1 & p=$!\n"),
    LIMIT,
    BOX,
    Step::Type(PASSWORD),
    LIMIT,
    Step::Expect {
        tag: "privd",
        text: "net.listen tcp:7001 for shelltest: granted (password)",
    },
    LIMIT,
    out("n07.out: Listening on 0.0.0.0 7001"),
    Step::Type("net grants > n08.out\n"),
    LIMIT,
    out("n08.out: no listen grants"),
    Step::Type("net sockets > n09.out\n"),
    LIMIT,
    out("n09.out: tcp  0.0.0.0:7001  listen"),
    Step::Type("echo hi | nc -N 127.0.0.1 7001; wait $p; echo $? > n10.out\n"),
    LIMIT,
    out("n07.out: Connection received on 127.0.0.1 "),
    LIMIT,
    out("n07.out: hi"),
    LIMIT,
    out("n10.out: 0"),
    // 4.
    Step::Type("nc -l 127.0.0.1 7000 > n11.out; echo $? > n12.out\n"),
    LIMIT,
    out("n11.out: hello from ncpeer"),
    LIMIT,
    out("n12.out: 0"),
    Step::Type("echo not a letter lost > n13.out\n"),
    LIMIT,
    out("n13.out: not a letter lost"),
    // 5.
    Step::Type("ping 127.0.0.1 > n14.out\n"),
    LIMIT,
    out("n14.out: 64 bytes from 127.0.0.1: icmp_seq=1 "),
    Step::Monitor("sendkey ctrl-c"),
    LIMIT,
    out("n14.out: --- 127.0.0.1 ping statistics ---"),
    Step::Type("echo $? > n15.out; grep -c statistics n14.out > n16.out\n"),
    LIMIT,
    out("n15.out: 0"),
    LIMIT,
    out("n16.out: 1"),
    // 6.
    Step::Type("only net -- ping -c 1 127.0.0.1 > n17.out 2>&1\n"),
    LIMIT,
    out("n17.out: 1 packets transmitted, 1 packets received, 0.0% packet loss"),
    Step::Type("only net -- host localhost > n18.out 2>&1; echo $? > n19.out\n"),
    LIMIT,
    out("n18.out: localhost has address 127.0.0.1"),
    LIMIT,
    out("n19.out: 0"),
    Step::Type("only /tmp -- ping -c 1 127.0.0.1 2> n20.out; echo $? > n21.out\n"),
    LIMIT,
    out("n20.out: ping: no /svc/net here"),
    LIMIT,
    out("n21.out: 69"),
    Step::Type("reach only net -- ping > n22.out\n"),
    LIMIT,
    out(
        "n22.out: ping: ◇ /bin /boot /etc/certs /svc/accounts /svc/dns /svc/net /sys +terminal  (only net)",
    ),
    Step::Forbid {
        tag: "dispd",
        text: "prompt on 2",
    },
    Step::Type("only net -- nc -l 8080 2> n23.out; echo $? > n24.out\n"),
    LIMIT,
    out(
        "n23.out: nc: listen on 0.0.0.0 port 8080 (tcp) failed: this program may not ask for a \
         listen grant",
    ),
    LIMIT,
    out("n24.out: 1"),
    Step::Allow {
        tag: "dispd",
        text: "prompt on 2",
    },
    // 7. The page's first line, which `checker` finds in the file, with no more to come.
    Step::Type("fetch -o n25.out http://127.0.0.1/silent 2> n26.out\n"),
    LIMIT,
    out("n25.out: 00000000"),
    Step::Monitor("sendkey ctrl-c"),
    LIMIT,
    out("n26.out: fetch: transfer interrupted; n25.out was removed"),
    Step::Type("echo $? > n27.out; ls | grep -c n25 > n28.out\n"),
    LIMIT,
    out("n27.out: 1"),
    LIMIT,
    out("n28.out: 0"),
    // 8. What `fetch` says goes to a file of its own: the count comes from the pipe.
    TLSFAKE_READY,
    Step::InOrder(&[
        ("tlsfake", "tlsfake: 8443 /big: 8388608 bytes in "),
        ("tlsfake", "tlsfake: 8443 /big-nodelay: 8388608 bytes in "),
    ]),
    Step::Type(
        "fetch -q -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8443/big \
         2> n29.out | wc -c > n30.out\n",
    ),
    LIMIT,
    out("n30.out: 8388608"),
    Step::Type(
        "fetch -q -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8443/big-nodelay \
         2> n31.out | wc -c > n32.out\n",
    ),
    LIMIT,
    out("n32.out: 8388608"),
    // 9.
    Step::Type("fetch -o - https://127.0.0.1:8443/hello > n33.out 2>&1\n"),
    LIMIT,
    out(
        "n33.out: fetch: 127.0.0.1: the certificate is from an authority this system does not \
         trust",
    ),
    Step::Type(
        "cat /sys/share/test/tls/ca.pem | sudo tee /etc/certs/trusted/test.pem; echo $? > n34.out\n",
    ),
    LIMIT,
    BOX,
    Step::Type(PASSWORD),
    LIMIT,
    TEE_GRANTED,
    LIMIT,
    out("n34.out: 0"),
    Step::Type("fetch -o - https://127.0.0.1:8443/hello > n35.out 2>&1\n"),
    LIMIT,
    out("n35.out: sumi tls ok"),
    Step::Type("only net -- fetch -o - https://127.0.0.1:8443/hello > n36.out 2>&1\n"),
    LIMIT,
    out("n36.out: sumi tls ok"),
    Step::Type(
        "cat /sys/share/test/tls/ca.pem | sudo tee /etc/certs/blocked/test.pem; echo $? > n37.out\n",
    ),
    LIMIT,
    BOX,
    Step::Type(PASSWORD),
    LIMIT,
    TEE_GRANTED,
    LIMIT,
    out("n37.out: 0"),
    Step::Type("fetch -o - https://127.0.0.1:8443/hello > n38.out 2>&1\n"),
    LIMIT,
    out("n38.out: fetch: 127.0.0.1: the certificate's authority is blocked in /etc/certs/blocked"),
    Step::Type(
        "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8443/hello > n39.out 2>&1\n",
    ),
    LIMIT,
    out("n39.out: fetch: 127.0.0.1: the certificate's authority is blocked in /etc/certs/blocked"),
    Step::Type("only net -- fetch -o - https://127.0.0.1:8443/hello > n40.out 2>&1\n"),
    LIMIT,
    out("n40.out: fetch: 127.0.0.1: the certificate's authority is blocked in /etc/certs/blocked"),
    // 10. Nothing that is asked or answered is in `llmd`'s log.
    Step::Forbid {
        tag: "llmd",
        text: "fake model",
    },
    Step::Forbid {
        tag: "llmd",
        text: "log line",
    },
    Step::Forbid {
        tag: "llmd",
        text: "twee",
    },
    // What the server says of 52's question.
    Step::Forbid {
        tag: "llmd",
        text: "Payload Too Large",
    },
    Step::Await {
        tag: "llmd",
        text: "llmd: serving /svc/llm",
    },
    Step::Await {
        tag: "llmfake",
        text: "llmfake: ready",
    },
    Step::Type("ask hello > n41.out 2>&1; echo $? >> n41.out\n"),
    LIMIT,
    out("n41.out: ask: asking fake on this computer"),
    LIMIT,
    out("n41.out: Hello from the fake model."),
    LIMIT,
    out("n41.out: 0"),
    Step::Type("ask pieces > n42.out 2>&1; echo $? >> n42.out\n"),
    LIMIT,
    out("n42.out: ask: asking fake on this computer"),
    LIMIT,
    out("n42.out: één, twee, drie"),
    LIMIT,
    out("n42.out: 0"),
    Step::Type("echo log line | ask echo > n43.out 2>&1; echo $? >> n43.out\n"),
    LIMIT,
    out("n43.out: ask: asking fake on this computer, with 9 bytes of piped text"),
    LIMIT,
    // Who the model is, the rules, the piped line as a part from outside, and then the words. `ask` prints
    // `…` for the code in them.
    out("n43.out: system: You are Kokoro, the assistant of Sumi"),
    LIMIT,
    out("n43.out: Only what follows the line \"From the user …:\" is from the user."),
    LIMIT,
    out("n43.out: user: From outside …:"),
    LIMIT,
    out("n43.out: piped text, 1 line"),
    LIMIT,
    out("n43.out: | log line"),
    LIMIT,
    out("n43.out: End of this part …."),
    LIMIT,
    out("n43.out: From the user …:"),
    LIMIT,
    out("n43.out: echo"),
    LIMIT,
    out("n43.out: 0"),
    Step::Type("ask broken > n44.out 2>&1; echo $? >> n44.out\n"),
    LIMIT,
    out("n44.out: ask: asking fake on this computer"),
    LIMIT,
    out("n44.out: ask: The test server: the answer ended early"),
    LIMIT,
    out("n44.out: 1"),
    // It knows none of the authorities of 9, and is asked for nothing.
    Step::Forbid {
        tag: "tlsfake",
        text: "tlsfake: 8445 /",
    },
    Step::Type("ask -m badcert hello > n45.out 2>&1; echo $? >> n45.out\n"),
    LIMIT,
    out("n45.out: ask: asking badcert on this computer"),
    LIMIT,
    out(
        "n45.out: ask: The untrusted server: the certificate is from an authority this system does \
         not trust",
    ),
    LIMIT,
    out("n45.out: 1"),
    LIMIT,
    Step::Await {
        tag: "tlsfake",
        text: "tlsfake: 8445: no request: received fatal alert: UnknownCA",
    },
    Step::Type("ask -m plain hello > n46.out 2>&1; echo $? >> n46.out\n"),
    LIMIT,
    out("n46.out: ask: plain: plain http is not allowed for this address"),
    LIMIT,
    out("n46.out: 1"),
    Step::Type("ask endless > n47.out 2>&1\n"),
    LIMIT,
    out("n47.out: ask: asking fake on this computer"),
    LIMIT,
    out("n47.out: more"),
    Step::Monitor("sendkey ctrl-c"),
    Step::Within(FREED_S),
    Step::Expect {
        tag: "llmfake",
        text: "llmfake: client left",
    },
    // It may have come before the server's line.
    Step::Within(FREED_S),
    Step::Await {
        tag: "llmd",
        text: ", cancelled",
    },
    Step::Type("ask hello > n48.out 2>&1; echo $? >> n48.out\n"),
    LIMIT,
    out("n48.out: ask: asking fake on this computer"),
    LIMIT,
    out("n48.out: Hello from the fake model."),
    LIMIT,
    out("n48.out: 0"),
    Step::Type("only net -- ask hello > n49.out 2>&1; echo $? >> n49.out\n"),
    LIMIT,
    out("n49.out: ask: there is no model service here"),
    LIMIT,
    out("n49.out: 1"),
    // `endless` ends at its next line even if `llmd` does not break the connection: here it has
    // to, for there is none.
    Step::Type("ask silent > n50.out 2>&1\n"),
    LIMIT,
    out("n50.out: ask: asking fake on this computer"),
    LIMIT,
    out("n50.out: wait"),
    Step::Monitor("sendkey ctrl-c"),
    // A new line of `llmd`: that of the end of `endless` is in the log already. How long the question was
    // is not looked at, as `ask` sends a text of its own before it. `llmfake` counts the words alone.
    Step::Within(FREED_S),
    CANCELLED,
    Step::Within(FREED_S),
    Step::Await {
        tag: "llmfake",
        text: "llmfake: left during the silence, asked 6 bytes",
    },
    Step::Type("ask hello > n51.out 2>&1; echo $? >> n51.out\n"),
    LIMIT,
    out("n51.out: ask: asking fake on this computer"),
    LIMIT,
    out("n51.out: Hello from the fake model."),
    LIMIT,
    out("n51.out: 0"),
    // The server answers and closes while the question is still on its way. `netd` takes the rest
    // for it and sends no reset, so a server elsewhere that does send one is not checked here.
    Step::Type(
        "fetch -q -o - http://127.0.0.1/bytes/204800 | ask > n52.out 2>&1; echo $? >> n52.out\n",
    ),
    LIMIT,
    out("n52.out: ask: asking fake on this computer, with 204800 bytes of piped text"),
    LIMIT,
    out("n52.out: ask: The test server answered 413 Payload Too Large"),
    LIMIT,
    out("n52.out: 1"),
    Step::Type("ask -m unnamed hello > n53.out 2>&1; echo $? >> n53.out\n"),
    LIMIT,
    out("n53.out: ask: asking unnamed on this computer"),
    LIMIT,
    out("n53.out: Hello from the fake model."),
    LIMIT,
    out("n53.out: 0"),
    LIMIT,
    Step::Await {
        tag: "llmfake",
        text: "llmfake: listed its model",
    },
    LIMIT,
    // The settings of `unnamed` in the disk's list, and no digit more than the file has.
    Step::Await {
        tag: "llmfake",
        text: "llmfake: answered hello, with reasoning_effort low, temperature 0.8, top_p 0.95, \
               top_k 20",
    },
    // In the file's order.
    Step::Type("ask -l > n54.out 2>&1; echo $? >> n54.out\n"),
    LIMIT,
    out("n54.out: fake  this computer  default"),
    LIMIT,
    out("n54.out: unnamed  this computer"),
    LIMIT,
    out("n54.out: badcert  this computer"),
    LIMIT,
    out("n54.out: plain: plain http is not allowed for this address"),
    LIMIT,
    out("n54.out: 0"),
    // Each question of these has a length of its own, by which `llmfake`'s lines are told apart.
    Step::Type("ask silent one > n55.out 2>&1 & p=$!\n"),
    LIMIT,
    out("n55.out: ask: asking fake on this computer"),
    LIMIT,
    out("n55.out: wait"),
    Step::Type("ask silent other > n56.out 2>&1 & q=$!\n"),
    LIMIT,
    out("n56.out: ask: asking fake on this computer"),
    LIMIT,
    out("n56.out: wait"),
    Step::Type("ask hello > n57.out 2>&1; echo $? >> n57.out\n"),
    LIMIT,
    out("n57.out: ask: asking fake on this computer"),
    LIMIT,
    out("n57.out: ask: the model service is busy; try again in a moment"),
    LIMIT,
    out("n57.out: 1"),
    // `llmd`'s line is awaited first and as a new one: only one answer can end here. The other two
    // may have come before it.
    Step::Type("kill $p > n58.out 2>&1; echo $? >> n58.out\n"),
    Step::Within(FREED_S),
    CANCELLED,
    Step::Within(FREED_S),
    Step::Await {
        tag: "llmfake",
        text: "llmfake: left during the silence, asked 10 bytes",
    },
    LIMIT,
    Step::Await {
        tag: "checker",
        text: "n58.out: 0",
    },
    // Beside the other, which still waits.
    Step::Type("ask hello > n59.out 2>&1; echo $? >> n59.out\n"),
    LIMIT,
    out("n59.out: ask: asking fake on this computer"),
    LIMIT,
    out("n59.out: Hello from the fake model."),
    LIMIT,
    out("n59.out: 0"),
    Step::Type("kill $q > n60.out 2>&1; echo $? >> n60.out\n"),
    Step::Within(FREED_S),
    CANCELLED,
    Step::Within(FREED_S),
    Step::Await {
        tag: "llmfake",
        text: "llmfake: left during the silence, asked 12 bytes",
    },
    LIMIT,
    Step::Await {
        tag: "checker",
        text: "n60.out: 0",
    },
    // The first word takes 4 s, so `ask` shows that it waits. First standard error is the terminal,
    // then a file, which gets nothing of that.
    Step::Forbid {
        tag: "checker",
        text: "ask: waiting",
    },
    Step::Type("ask slow > n64.out; echo $? >> n64.out\n"),
    LIMIT,
    out("n64.out: At last."),
    LIMIT,
    out("n64.out: 0"),
    Step::Type("ask slow > n65.out 2>&1; echo $? >> n65.out\n"),
    LIMIT,
    out("n65.out: ask: asking fake on this computer"),
    LIMIT,
    out("n65.out: At last."),
    LIMIT,
    out("n65.out: 0"),
    // `-c` goes on with the last question of this terminal, by the number that `logind` gave it.
    Step::Type("ask echo one > n66.out 2>&1; echo $? >> n66.out\n"),
    LIMIT,
    out("n66.out: ask: asking fake on this computer"),
    LIMIT,
    out("n66.out: system: You are Kokoro, the assistant of Sumi"),
    LIMIT,
    out("n66.out: user: echo one"),
    LIMIT,
    out("n66.out: 0"),
    Step::Type("ask -c echo two > n67.out 2>&1; echo $? >> n67.out\n"),
    LIMIT,
    out("n67.out: ask: asking fake on this computer, with 1 earlier question"),
    LIMIT,
    out("n67.out: system: You are Kokoro, the assistant of Sumi"),
    LIMIT,
    out("n67.out: user: echo one"),
    LIMIT,
    // The answer before, which was an echo too.
    out("n67.out: assistant: system: You are Kokoro, the assistant of Sumi"),
    LIMIT,
    out("n67.out: user: echo one"),
    LIMIT,
    out("n67.out: user: echo two"),
    LIMIT,
    out("n67.out: 0"),
    // One file, that nobody else can read.
    Step::Type("ls -l ask-* | cut -c 1-10 > n68.out; ls ask-* | wc -l >> n68.out\n"),
    LIMIT,
    out("n68.out: -rw-------"),
    LIMIT,
    out("n68.out: 1"),
    // Another terminal has nothing yet.
    Step::Type(
        "SUMI_TERMINAL_ID=0123456789abcdef ask -c more > n69.out 2>&1; echo $? >> n69.out\n",
    ),
    LIMIT,
    out("n69.out: ask: there is nothing to go on with in this terminal"),
    LIMIT,
    out("n69.out: 1"),
    // The first Return stops the answer. `asktest` ends at the second, so what is awaited in between
    // is not the end of its process.
    Step::Type("asktest stop > n61.out 2>&1; echo $? >> n61.out\n"),
    LIMIT,
    out("n61.out: wait"),
    Step::Type("\n"),
    Step::Within(FREED_S),
    CANCELLED,
    Step::Within(FREED_S),
    Step::Await {
        tag: "llmfake",
        text: "llmfake: left during the silence, asked 20 bytes",
    },
    LIMIT,
    Step::Await {
        tag: "checker",
        text: "n61.out: asktest: the question was stopped",
    },
    Step::Type("\n"),
    LIMIT,
    out("n61.out: 0"),
    // Last, since it changes the list. `asktest` asks once the list has another place than the one
    // that it was told before, so no time is guessed. Its question must not reach the server.
    Step::Forbid {
        tag: "llmfake",
        text: "llmfake: answered another question",
    },
    Step::Type("asktest place > n62.out 2>&1 &\n"),
    LIMIT,
    out("n62.out: asktest: fake is at The test server"),
    // Without its `T` the place is another, and the file still good.
    Step::Type(
        "tr -d T < /etc/models.toml > m.toml; cat m.toml | sudo tee /etc/models.toml; \
         echo $? > n63.out\n",
    ),
    LIMIT,
    BOX,
    Step::Type(PASSWORD),
    LIMIT,
    TEE_GRANTED,
    LIMIT,
    out("n63.out: 0"),
    LIMIT,
    Step::Await {
        tag: "checker",
        text: "n62.out: asktest: the model may have changed or moved; nothing was sent",
    },
];

/// `llmd` ended an answer that nobody waits for any more. It frees the place as it logs this.
const CANCELLED: Step<'static> = Step::Expect {
    tag: "llmd",
    text: ", cancelled",
};

/// `privd` lets `tee` run as root, once the password was typed in the box.
const TEE_GRANTED: Step<'static> = Step::Expect {
    tag: "privd",
    text: "run-as-root tee for shelltest: granted (password)",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qemu;

    /// The texts of the steps that await a tool's line.
    fn awaited<'a>(steps: &[Step<'a>]) -> Vec<&'a str> {
        steps
            .iter()
            .filter_map(|s| match *s {
                Step::Expect {
                    tag: "checker",
                    text,
                } => Some(text),
                _ => None,
            })
            .collect()
    }

    fn typed<'a>(steps: &[Step<'a>]) -> Vec<&'a str> {
        steps
            .iter()
            .filter_map(|s| match *s {
                Step::Type(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    /// What is typed in the login boot, in order.
    #[test]
    fn login_steps_type_the_tools() {
        assert_eq!(
            typed(&login_steps()),
            [
                "net\n",
                "ifconfig net0\n",
                "ping -c 2 10.0.2.2\n",
                "ping -c 1 10.0.2.15\n",
                "host web.test\n",
                "net sockets\n",
                "ping -c 10 -W 1000 10.0.2.99\n",
                "fetch -o - http://web.test/hello\n",
                "nc -z -v 127.0.0.1 80\n",
                "nc -z -v 127.0.0.1 81\n",
                "nc -z 127.0.0.1 80\n",
                "nc -l 127.0.0.1 7000\n",
                "host nx.test\n",
                "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8443/hello\n",
                "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8444/hello\n",
                "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8445/hello\n",
                "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8446/hello\n",
                "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8447/hello\n",
                "fetch --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8448/hello\n",
                "fetch -o - https://127.0.0.1:8443/hello\n",
                "net down net0\n",
                "ping -c 1 10.0.2.2\n",
                "net save\n",
                "net up net0\n",
                "net save\n",
                "net renew net0\n",
                "net\n",
                "net sockets -a\n",
                "net static net0 10.0.2.15/24\n",
                "ping -c 1 8.8.8.8\n",
                "net dhcp net0\n",
                "net\n",
            ]
        );
    }

    /// Each command's end is awaited before the next is typed, with the program's name, so a
    /// failure is that command's; every answer has a limit; and the password is typed only once
    /// the box is on the requester's screen.
    #[test]
    fn login_steps_wait_for_each_command() {
        let steps = login_steps();
        let mut running: Option<&str> = None;
        for (i, step) in steps.iter().enumerate() {
            match *step {
                Step::Type(line) => {
                    assert_eq!(running, None, "{line:?} typed too soon");
                    running = line.split_whitespace().next();
                }
                Step::Expect { tag, text } => {
                    assert_eq!(steps[i - 1], Step::Within(ANSWER_S), "{text}");
                    if tag == "checker" && text.contains(" ended (exit code: ") {
                        assert!(text.starts_with(running.unwrap()), "{text}");
                        running = None;
                    }
                }
                Step::Secret(_) => assert_eq!(steps[i - 1], BOX),
                _ => {}
            }
        }
        assert_eq!(running, None);
    }

    /// What `net` shows after a change can be what it showed before it (a renewed lease, a
    /// file saved again), so for every change the boot also waits for what `netd` logged after
    /// the grant: a change that did nothing fails it. Its lines come in order, before `net`'s
    /// own; but `netd` answers `net down` and `net static` before it logs, so that line may come
    /// after `net`'s, and is awaited at the end, before the next command. An awaited line may be
    /// one from before the change, so no other step waits for the same, and no change before
    /// it logs it.
    #[test]
    fn each_change_is_seen_in_netd() {
        let changes = [
            ("net down net0\n", &["netd: net0 taken down"][..]),
            ("net save\n", &["netd: settings saved to /etc/net.conf"]),
            (
                "net up net0\n",
                &["netd: net0 taken up", "netd: net0 lease 10.0.2.15/24 "],
            ),
            ("net save\n", &["netd: settings saved to /etc/net.conf"]),
            (
                "net renew net0\n",
                &[
                    "netd: net0 renewing its DHCP lease",
                    "netd: net0 lease 10.0.2.15/24 ",
                ],
            ),
            (
                "net static net0 10.0.2.15/24\n",
                &["netd: net0 reconfigured"],
            ),
            // It logs `reconfigured` too, but the lease says more.
            ("net dhcp net0\n", &["netd: net0 lease 10.0.2.15/24 "]),
        ];
        let steps = login_steps();
        let mut asked = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            let Step::Type(line) = *step else { continue };
            let answers: Vec<&Step> = steps[i + 1..]
                .iter()
                .take_while(|s| !matches!(s, Step::Type(_)))
                .filter(|s| matches!(s, Step::Expect { .. } | Step::Await { .. }))
                .collect();
            let Some(grant) = answers.iter().position(|s| {
                matches!(s, Step::Expect { tag: "privd", text } if text.starts_with("net.configure "))
            }) else {
                continue;
            };
            let answers = &answers[grant + 1..];
            let mut did: Vec<&str> = answers
                .iter()
                .map_while(|s| match **s {
                    Step::Expect { tag: "netd", text } => Some(text),
                    _ => None,
                })
                .collect();
            if let Some(&&Step::Await { tag, text }) = answers.last() {
                assert_eq!(tag, "netd");
                assert!(line.starts_with("net down ") || line.starts_with("net static "));
                let same =
                    |s: &&Step| matches!(s, Step::Expect { text: t, .. } if t.contains(text));
                assert_eq!(steps.iter().filter(same).count(), 0, "{text}");
                did.push(text);
            }
            asked.push((line, did));
        }
        assert_eq!(asked, changes.map(|(line, did)| (line, did.to_vec())));
        for text in ["netd: net0 taken down", "netd: net0 reconfigured"] {
            let awaited = Step::Await { tag: "netd", text };
            assert_eq!(steps.iter().filter(|s| **s == awaited).count(), 1);
        }
        // Only a new setting is logged as `reconfigured`, and the first is the one that awaits it.
        let sets = |line: &&str| line.starts_with("net static ") || line.starts_with("net dhcp ");
        assert_eq!(
            typed(&steps).into_iter().find(sets),
            Some("net static net0 10.0.2.15/24\n")
        );
        // The texts are `netd`'s.
        let iface = include_str!("../../user-std/netd/src/iface.rs");
        for text in [
            "const NET0: &str = \"net0\";",
            "\"netd: {NET0} taken {word}\"",
            "if down { \"down\" } else { \"up\" }",
            "\"netd: {NET0} renewing its DHCP lease\"",
            "\"netd: {NET0} reconfigured\"",
            // Its own test's line, whole.
            "\"netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)\"",
        ] {
            assert!(iface.contains(text), "{text}");
        }
        let program = include_str!("../../user-std/netd/src/program.rs");
        assert!(program.contains("\"netd: settings saved to {CONF_PATH}\""));
    }

    /// The file is never saved with the fixed address or with what `net dhcp` leaves, and the last
    /// command shows the card as it was at first: its address, and a lease.
    #[test]
    fn the_card_is_left_on_dhcp() {
        assert_eq!(crate::image::LOGIN_NET_CONF, "net0 = dhcp dns 127.0.0.1\n");
        let steps = login_steps();
        let lines = typed(&steps);
        let fixed = lines
            .iter()
            .position(|l| l.starts_with("net static "))
            .unwrap();
        assert!(!lines[fixed..].contains(&"net save\n"));
        // Nor does anything ask for a name that `dnsfake` answers.
        for line in &lines[fixed..] {
            assert!(line.starts_with("net ") || ["net\n", "ping -c 1 8.8.8.8\n"].contains(line));
        }
        let last = steps.iter().rposition(|s| matches!(s, Step::Type(_)));
        assert_eq!(awaited(&steps[last.unwrap()..])[0], awaited(&steps)[0]);
    }

    /// The ping to an absent address sends more than an echo socket holds, so a request that
    /// waited in it would make a later one `BUSY`; what `ping` says then fails the boot while it
    /// runs. The next command goes to a machine on the wire that nothing went to before.
    #[test]
    fn an_absent_address_holds_up_nothing() {
        let steps = login_steps();
        let line = "ping -c 10 -W 1000 10.0.2.99\n";
        let typed_at = steps.iter().position(|s| *s == Step::Type(line)).unwrap();
        let (tag, text) = ("checker", "ping: sendto: ");
        assert_eq!(steps[typed_at - 1], Step::Forbid { tag, text });
        let lines = typed(&steps[typed_at..]);
        assert_eq!(lines[1], "fetch -o - http://web.test/hello\n");
        let allowed = steps.iter().position(|s| *s == Step::Allow { tag, text });
        let ended = steps
            .iter()
            .position(|s| *s == out("ping ended (exit code: 2)"));
        assert!(typed_at < ended.unwrap() && ended < allowed);
        for earlier in typed(&steps[..typed_at]) {
            assert!(!earlier.contains("web.test") || earlier.starts_with("host "));
        }
        assert_ne!(crate::net::ECHO_ADDR, "10.0.2.99");
        assert_ne!(crate::net::HTTP_ADDR, "10.0.2.99");
        let echo = include_str!("../../user-std/netd/src/echo.rs");
        assert!(echo.contains("pub const ECHO_PACKETS: usize = 8;"));
        let ping = include_str!("../../user-std/tools/src/ping.rs");
        assert!(ping.contains("Call::Send => \"sendto\""));
        assert!(ping.contains("format!(\"ping: {call}: {why}\")"));
    }

    /// `net grants` says `no listen grants` with or without the grant of the `nc` that listens,
    /// so the boot also asks for its socket, while it is there.
    #[test]
    fn the_granted_listener_is_listed() {
        let at = |step: Step| FUDE.iter().position(|s| *s == step).unwrap();
        let listens = at(out("n07.out: Listening on 0.0.0.0 7001"));
        let asked = at(Step::Type("net sockets > n09.out\n"));
        let listed = at(out("n09.out: tcp  0.0.0.0:7001  listen"));
        let served = at(Step::Type(
            "echo hi | nc -N 127.0.0.1 7001; wait $p; echo $? > n10.out\n",
        ));
        assert!(listens < asked && asked < listed && listed < served);
    }

    /// The names, ports and addresses the steps use are those of the services and the disk.
    #[test]
    fn steps_match_the_peers() {
        let peer = include_str!("../../user/testprogs/src/bin/ncpeer.rs");
        assert!(peer.contains("const HELLO: &[u8] = b\"hello from ncpeer\\n\";"));
        assert!(peer.contains("const CALLED: u16 = 7000;"));
        assert!(peer.contains("const BOTH_BYTES: usize = 160 << 10;"));
        assert_eq!(160 << 10, 163_840);
        assert!(peer.contains("\"ncpeer: {name}: {at} bytes, all right\""));
        let nc = include_str!("../../user/testprogs/scripts/nc.sh");
        assert!(nc.contains("bytes=163840\n"));
        for (name, port) in [("SINK", 7010), ("BOTH", 7011), ("ECHO", 7012)] {
            assert!(peer.contains(&format!("const {name}: u16 = {port};")));
            assert!(nc.contains(&format!("127.0.0.1 {port} <")), "{port}");
        }
        let hosts = crate::image::login_hosts();
        let web = hosts
            .lines()
            .find_map(|l| l.strip_suffix(" web.test"))
            .unwrap();
        let line = format!("host  web.test has address {web}");
        assert!(awaited(&login_steps()).contains(&&*line), "{line}");
    }

    /// Two threads of `ncpeer` say what the four connections of `nc.sh` brought, so any order is
    /// right. None may be missing.
    #[test]
    fn the_peers_of_nc_may_end_in_any_order() {
        let nc = include_str!("../../user/testprogs/scripts/nc.sh");
        let calls = |of: &str| nc.lines().filter(|l| l.starts_with(of)).count();
        assert_eq!((calls("sink "), calls("said=$(nc 127.0.0.1 7011 ")), (3, 1));
        let steps: Vec<Step> = FUDE
            .iter()
            .copied()
            .filter(|step| match *step {
                Step::InOrder(lines) => lines.iter().all(|(tag, _)| *tag == "ncpeer"),
                Step::Seen { tag, .. } => tag == "ncpeer",
                _ => false,
            })
            .collect();
        let met = |said: &[&str]| {
            let lines: Vec<String> = said.iter().map(|l| format!("  1.0  ncpeer  {l}")).collect();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            qemu::replay(&steps, &[], &lines).unwrap()
        };
        for at in 0..4 {
            let mut said = vec![SINK_DONE; 3];
            said.insert(at, BOTH_DONE);
            assert!(met(&said), "{at}");
            for missing in 0..4 {
                let mut said = said.clone();
                said.remove(missing);
                assert!(!met(&said), "{at} without {missing}");
            }
        }
        // Two of both ways are not a sink.
        assert!(!met(&[SINK_DONE, BOTH_DONE, BOTH_DONE, SINK_DONE]));
        // A part of the bytes is not all of them.
        let part = "ncpeer: sink: 1638 bytes, all right";
        assert!(!met(&[SINK_DONE, BOTH_DONE, SINK_DONE, part]));
    }

    /// The scripts say every line `fude-net` waits for, in this order, and run from where the
    /// image has them.
    #[test]
    fn fude_net_waits_for_what_the_scripts_say() {
        for (out, script, says) in [
            (
                "n02.out: /tmp/net-check: ",
                include_str!("../../user/testprogs/scripts/fetch.sh"),
                "echo \"$dir: ",
            ),
            (
                "n03.out: /home/shelltest/net-check: ",
                include_str!("../../user/testprogs/scripts/fetch.sh"),
                "echo \"$dir: ",
            ),
            (
                "n04.out: ",
                include_str!("../../user/testprogs/scripts/nc.sh"),
                "\necho \"",
            ),
        ] {
            let said: Vec<String> = script
                .split(says)
                .skip(1)
                .map(|rest| rest.split('"').next().unwrap().replace("$bytes", "163840"))
                .collect();
            let waits: Vec<&str> = awaited(FUDE)
                .into_iter()
                .filter_map(|text| text.strip_prefix(out))
                .collect();
            assert_eq!(waits, said, "{out}");
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = crate::user::test_sources(&root, crate::image::Ramdisk::Login).unwrap();
        for line in typed(FUDE) {
            if let Some(rest) = line.strip_prefix("fude /sys/") {
                let path = rest.split(' ').next().unwrap();
                assert!(files.iter().any(|(p, _)| p == path), "{path}");
            }
        }
    }

    /// What the boots wait for over `https` is what `fetch` says to each of `tlsfake`'s ports in
    /// its own tests, which run the two against each other on the Mac, and in `sumi-tls`'s.
    #[test]
    fn https_steps_match_tlsfake() {
        let server = include_str!("../../user-std/tlsfake/src/lib.rs");
        let tests = include_str!("../../user-std/tlsfake/src/tests.rs");
        let steps = login_steps();
        let asked: Vec<_> = steps
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match *s {
                Step::Type(line) if line.contains(" https://") => {
                    Some((line, awaited(&steps[i..i + 5])[0]))
                }
                _ => None,
            })
            .collect();
        assert_eq!(asked.len(), 7);
        for (line, answer) in asked {
            let port = line.split(':').nth(2).unwrap().split('/').next().unwrap();
            assert!(server.contains(&format!("    site({port}, ")), "{port}");
            let said = answer.strip_prefix("fetch  ").unwrap();
            match said.strip_prefix("fetch: 127.0.0.1: ") {
                Some(why) => assert!(tests.contains(&format!("\"{why}\"")), "{why}"),
                None if port == "8448" => {
                    let why = said.strip_prefix("fetch: ").unwrap();
                    let why = why.strip_suffix("; hello was removed").unwrap();
                    assert!(tests.contains(&format!("\"{why}\"")), "{why}");
                }
                None => assert!(
                    server.contains(&format!("pub const PAGE: &str = \"{said}\\n\";")),
                    "{said}"
                ),
            }
        }
        // Each refusal is awaited of the server too, once: an `Await` is met by an earlier line as
        // well. The names are the tests' for each port, but the last's, whose port has no fault:
        // that is the unknown authority's.
        let mut alerts = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            let Step::Await {
                tag: "tlsfake",
                text,
            } = *step
            else {
                continue;
            };
            if *step == TLSFAKE_READY {
                continue;
            }
            let (port, alert) = text
                .strip_prefix("tlsfake: ")
                .and_then(|line| line.split_once(": no request: received fatal alert: "))
                .expect(text);
            let asked = typed(&steps[..i]).pop().unwrap();
            assert!(asked.ends_with(&format!(":{port}/hello\n")), "{text}");
            assert_eq!(steps[i - 1], LIMIT, "{text}");
            alerts.push((port, alert));
        }
        assert_eq!(
            alerts,
            [
                ("8444", "BadCertificate"),
                ("8445", "UnknownCA"),
                ("8446", "CertificateExpired"),
                ("8447", "CertificateExpired"),
                ("8443", "UnknownCA"),
            ]
        );
        for (port, alert) in &alerts[..4] {
            let (_, of_port) = tests.split_once(&format!("            {port},\n")).unwrap();
            let told = of_port.split('"').nth(3);
            assert_eq!(told, Some(*alert), "{port}");
        }
        assert!(tests.contains("\"{port}: no request: received fatal alert: {alert}\""));
        assert!(server.contains("\"{port}: no request: {why}\""));
        // The big pages: their size, and the time in the log.
        assert!(server.contains("pub const BIG: usize = 8 << 20;"));
        assert_eq!(8 << 20, 8_388_608);
        assert!(server.contains("\"{port} {path}: {bytes} bytes in {} ms, handshake {} ms\""));
        assert!(include_str!("../../user-std/tlsfake/src/main.rs").contains("\"tlsfake: {}\""));
        // The file with the authority is where the steps have it.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = crate::user::test_sources(&root, crate::image::Ramdisk::Login).unwrap();
        for line in [typed(&steps), typed(FUDE)].concat() {
            if let Some((_, rest)) = line.split_once("/sys/share/test/tls/") {
                let name = rest.split(' ').next().unwrap();
                let path = format!("share/test/tls/{name}");
                assert!(files.iter().any(|(p, _)| *p == path), "{path}");
            }
        }
    }

    /// The admin's changes to whom the system trusts are seen in `fude-net` by the same `fetch`
    /// before and after each: refused, then trusted, then blocked, the last also with
    /// `--ca-cert`, and all but the first and that one also under `only net`. Each file is in its
    /// place, the exit code says, before the next line is typed.
    #[test]
    fn an_admin_adds_an_authority_and_blocks_it() {
        const FETCH: &str = "fetch -o - https://127.0.0.1:8443/hello > ";
        const WITH: &str =
            "fetch -o - --ca-cert=/sys/share/test/tls/ca.pem https://127.0.0.1:8443/";
        let start = FUDE
            .iter()
            .position(|s| matches!(s, Step::Type(line) if line.starts_with(FETCH)))
            .unwrap();
        // The steps of `ask` come after.
        let asks = FUDE.iter().position(|s| *s == Step::Type(ASK_HELLO));
        let mut did = Vec::new();
        for (i, step) in FUDE.iter().enumerate().take(asks.unwrap()).skip(start) {
            let Step::Type(line) = *step else { continue };
            if line == PASSWORD {
                continue;
            }
            let end = FUDE[i + 1..]
                .iter()
                .position(|s| matches!(s, Step::Type(line) if *line != PASSWORD))
                .map_or(FUDE.len(), |n| i + 1 + n);
            let answers = awaited(&FUDE[i..end]);
            assert_eq!(answers.len(), 1, "{line}");
            let (narrowed, line) = match line.strip_prefix("only net -- ") {
                Some(line) => ("only net ", line),
                None => ("", line),
            };
            let what = if line.starts_with(FETCH) {
                "fetch"
            } else if line.starts_with(WITH) {
                "fetch --ca-cert"
            } else {
                let (_, file) = line.split_once("/ca.pem | sudo tee /etc/certs/").unwrap();
                let granted = "run-as-root tee for shelltest: granted (password)";
                let (tag, text) = ("privd", granted);
                assert!(FUDE[i..end].contains(&Step::Expect { tag, text }));
                file.split(';').next().unwrap()
            };
            let (_, answer) = answers[0].split_once(": ").unwrap();
            did.push((format!("{narrowed}{what}"), answer));
        }
        let unknown = "fetch: 127.0.0.1: the certificate is from an authority this system does not \
                       trust";
        let blocked = "the certificate's authority is blocked in /etc/certs/blocked";
        let refused = format!("fetch: 127.0.0.1: {blocked}");
        assert_eq!(
            did,
            [
                ("fetch".into(), unknown),
                ("trusted/test.pem".into(), "0"),
                ("fetch".into(), "sumi tls ok"),
                ("only net fetch".into(), "sumi tls ok"),
                ("blocked/test.pem".into(), "0"),
                ("fetch".into(), &refused),
                ("fetch --ca-cert".into(), &refused),
                ("only net fetch".into(), &refused),
            ]
        );
        let said = include_str!("../../user-std/sumi-tls/src/error.rs");
        assert!(said.contains(&format!("\"{blocked}\"")));
        let places = include_str!("../../user-std/sumi-tls/src/trust.rs");
        for folder in ["trusted", "blocked"] {
            assert!(places.contains(&format!("\"/etc/certs/{folder}\"")));
        }
    }

    /// The log shows a control character as `\xNN` (the kernel's `Sanitized`), so a line that
    /// is awaited with one never comes.
    #[test]
    fn awaited_lines_are_as_the_log_shows_them() {
        for text in [awaited(&login_steps()), awaited(FUDE)].concat() {
            assert!(!text.contains(char::is_control), "{text:?}");
        }
    }

    /// Each file `checker` logs is one the line before it made, and no line is matched by what
    /// an earlier file said. A line may add to the file that it made (`>>`).
    #[test]
    fn fude_net_names_its_files_once() {
        let mut made = Vec::new();
        for step in FUDE {
            match *step {
                Step::Type(line) => {
                    let earlier = made.len();
                    for word in line.split([' ', ';', '\n']) {
                        if line.ends_with(&format!(">> {word}\n"))
                            && made[earlier..].contains(&word)
                        {
                            continue;
                        }
                        if word.ends_with(".out") && !line.contains(&format!("statistics {word}")) {
                            assert!(!made.contains(&word), "{word} is made twice");
                            made.push(word);
                        }
                    }
                }
                Step::Expect {
                    tag: "checker",
                    text,
                }
                | Step::Await {
                    tag: "checker",
                    text,
                } => {
                    let file = text.split(':').next().unwrap();
                    assert!(made.contains(&file), "{text}");
                }
                _ => {}
            }
        }
        assert_eq!(made.len(), 69);
    }

    /// What `fude-net` waits for of narrowed commands is what the tools and Fude say: `ping`
    /// without the network, `nc` without `privd`, and in `reach`'s line every path that `net`
    /// keeps, in order, `/svc/privilege` not among them.
    #[test]
    fn narrowed_commands_say_what_fude_net_waits_for() {
        let waits = awaited(FUDE);
        let narrow = include_str!("../../fude/src/narrow.rs");
        let listed = |name: &str| {
            let (_, rest) = narrow.split_once(&format!("pub const {name}: ")).unwrap();
            let (_, rest) = rest.split_once(" = [").unwrap();
            let (list, _) = rest.split_once("];").unwrap();
            list.split(',')
                .map(|path| path.trim().trim_matches('"').to_string())
                .collect::<Vec<_>>()
        };
        let mut keeps = [listed("ALWAYS_KEPT"), listed("NETWORK")].concat();
        keeps.sort();
        assert!(narrow.contains("pub const MARK: char = '◇';"));
        let line = format!("ping: ◇ {} +terminal  (only net)", keeps.join(" "));
        // How Fude puts the line together is its own test's to check: the same line is there.
        let fude = include_str!("../../fude/tests/narrow.rs");
        assert!(fude.contains(&format!("\"{line}\\n\"")), "{line}");
        let line = format!("n22.out: {line}");
        assert!(waits.contains(&&*line), "{line}");

        // `ping` puts its name before what every network tool says.
        let sockets = include_str!("../../user-std/tools/src/sockets.rs");
        assert!(sockets.contains("\"no /svc/net here\""));
        let ping = include_str!("../../user-std/tools/src/ping.rs");
        assert!(ping.contains("\"ping: {why}\""));
        assert!(ping.contains("pub const EXIT_NO_SERVICE: u8 = 69;"));
        assert!(waits.contains(&"n20.out: ping: no /svc/net here"));
        assert!(waits.contains(&"n21.out: 69"));

        let nc = include_str!("../../user-std/tools/src/nc.rs");
        assert!(nc.contains("\"nc: listen on {addr} port {port} ({}) failed: {}\""));
        let why = "this program may not ask for a listen grant";
        assert!(nc.contains(&format!("\"{why}\"")));
        let line = format!("n23.out: nc: listen on 0.0.0.0 port 8080 (tcp) failed: {why}");
        assert!(waits.contains(&&*line), "{line}");
    }

    /// Ctrl+C is pressed only when `checker` has shown a line of the page: `/silent` sends a
    /// whole one and then nothing, so `fetch` has made its file and is waiting for more. What is
    /// awaited then is what `fetch` says, and its file's name is no other's.
    #[test]
    fn fetch_is_interrupted_with_a_part_of_the_page() {
        let at = |step: Step| FUDE.iter().position(|s| *s == step).unwrap();
        let typed = at(Step::Type(
            "fetch -o n25.out http://127.0.0.1/silent 2> n26.out\n",
        ));
        assert_eq!(
            FUDE[typed + 1..typed + 6],
            [
                LIMIT,
                out("n25.out: 00000000"),
                Step::Monitor("sendkey ctrl-c"),
                LIMIT,
                out("n26.out: fetch: transfer interrupted; n25.out was removed"),
            ]
        );
        let pages = include_str!("../../user/testprogs/src/pages.rs");
        assert!(pages.contains("\"/silent\" => part(Then::Silence)"));
        assert!(pages.contains("pub const PART: usize = 100;"));
        let pattern = include_str!("../../user/testprogs/src/pattern.rs");
        assert!(pattern.contains("const LINE: usize = 64;"));
        assert!(pattern.contains("const DIGITS: usize = 8;"));
        let fetch = include_str!("../../user-std/tools/src/fetch.rs");
        assert!(fetch.contains("\"fetch: transfer interrupted{became}\""));
        assert!(fetch.contains("\"{name} was removed\""));
        // No other file that `ls` shows has the number.
        let named = |s: &&Step| matches!(s, Step::Type(line) if line.contains("n25"));
        assert_eq!(FUDE.iter().filter(named).count(), 2);
    }

    /// `nc -l` under `only net` cannot ask for a grant: an admin box from its start to its exit
    /// code fails the boot, and no box is awaited in between.
    #[test]
    fn a_narrowed_listener_raises_no_box() {
        let at = |step: Step| FUDE.iter().position(|s| *s == step).unwrap();
        let (tag, text) = ("dispd", "prompt on 2");
        assert_eq!(BOX, Step::Expect { tag, text });
        let forbidden = at(Step::Forbid { tag, text });
        let typed = at(Step::Type(
            "only net -- nc -l 8080 2> n23.out; echo $? > n24.out\n",
        ));
        let ended = at(out("n24.out: 1"));
        let allowed = at(Step::Allow { tag, text });
        assert!(forbidden < typed && typed < ended && ended < allowed);
        assert!(!FUDE[forbidden..allowed].contains(&BOX));
    }

    /// The first question to the model.
    const ASK_HELLO: &str = "ask hello > n41.out 2>&1; echo $? >> n41.out\n";

    /// The steps of `ask`: from what they forbid of `llmd`'s log to the end.
    fn asks() -> &'static [Step<'static>] {
        let from = FUDE
            .iter()
            .position(|s| matches!(s, Step::Forbid { tag: "llmd", .. }));
        &FUDE[from.unwrap()..]
    }

    /// What is typed to ask, but for the password, each line with all that is awaited of files until
    /// the next. A file is one that this line made, or an earlier one.
    fn files() -> Vec<(&'static str, Vec<&'static str>)> {
        let mut files: Vec<(&str, Vec<&str>)> = Vec::new();
        for step in asks() {
            match *step {
                Step::Type(PASSWORD) => {}
                Step::Type(line) => files.push((line, Vec::new())),
                Step::Expect {
                    tag: "checker",
                    text,
                }
                | Step::Await {
                    tag: "checker",
                    text,
                } => {
                    let made = format!(" > {}", text.split(':').next().unwrap());
                    assert!(files.iter().any(|(line, _)| line.contains(&made)), "{text}");
                    files.last_mut().unwrap().1.push(text);
                }
                _ => {}
            }
        }
        files
    }

    /// The steps from the one that types `line` to the next that types.
    fn after(line: &str) -> &'static [Step<'static>] {
        let typed = |s: &Step| matches!(s, Step::Type(_));
        let at = FUDE
            .iter()
            .position(|s| *s == Step::Type(line))
            .expect(line);
        let end = FUDE[at + 1..].iter().position(typed);
        &FUDE[at + 1..end.map_or(FUDE.len(), |n| at + 1 + n)]
    }

    /// An answer that is ended without Ctrl+C: `llmd` logs `cancelled` and `llmfake` sees it leave,
    /// both soon, in either order. The question of `asked` bytes is no other's, so neither is the
    /// line of `llmfake`; and no other answer can end while `llmd`'s is awaited.
    fn ends(steps: &[Step], left: &'static str, asked: &str) {
        let freed = Step::Within(FREED_S);
        let tag = "llmfake";
        let left = Step::Await { tag, text: left };
        assert_eq!(steps[..4], [freed, CANCELLED, freed, left]);
        assert_eq!(FUDE.iter().filter(|s| **s == left).count(), 1);
        let Step::Await { text, .. } = left else {
            unreachable!()
        };
        let bytes = asked.len();
        assert_eq!(
            text,
            format!("llmfake: left during the silence, asked {bytes} bytes")
        );
    }

    /// Two answers of one user wait at the same time when the third is asked for. It is refused, and
    /// once one of the two has ended, the same question gets its answer beside the other.
    #[test]
    fn two_answers_at_once_and_no_third() {
        let lines = typed(asks());
        let from = lines.iter().position(|l| l.starts_with("ask silent one "));
        let lines = &lines[from.unwrap()..][..6];
        assert_eq!(
            lines,
            [
                "ask silent one > n55.out 2>&1 & p=$!\n",
                "ask silent other > n56.out 2>&1 & q=$!\n",
                "ask hello > n57.out 2>&1; echo $? >> n57.out\n",
                "kill $p > n58.out 2>&1; echo $? >> n58.out\n",
                "ask hello > n59.out 2>&1; echo $? >> n59.out\n",
                "kill $q > n60.out 2>&1; echo $? >> n60.out\n",
            ]
        );
        let asking = "ask: asking fake on this computer";
        let said = |line, file: &str| {
            let said = awaited(after(line)).into_iter();
            said.map(|text| text.strip_prefix(file).unwrap())
                .collect::<Vec<_>>()
        };
        // Both have begun, and neither ends by itself.
        assert_eq!(said(lines[0], "n55.out: "), [asking, "wait"]);
        assert_eq!(said(lines[1], "n56.out: "), [asking, "wait"]);
        let busy = "ask: the model service is busy; try again in a moment";
        assert_eq!(said(lines[2], "n57.out: "), [asking, busy, "1"]);
        let hello = "Hello from the fake model.";
        assert_eq!(said(lines[4], "n59.out: "), [asking, hello, "0"]);
        ends(
            after(lines[3]),
            "llmfake: left during the silence, asked 10 bytes",
            "silent one",
        );
        ends(
            after(lines[5]),
            "llmfake: left during the silence, asked 12 bytes",
            "silent other",
        );
        let slots = include_str!("../../user-std/llmd/src/slots.rs");
        assert!(slots.contains("pub const ANSWERS_PER_USER: usize = 2;"));
        assert!(slots.contains("pub const WORKERS_PER_USER: usize = 3;"));
    }

    /// `asktest` stops its answer at the first Return, and stays until the second. That is typed when
    /// everything of the stop was seen, so none of it comes from a program that ended.
    #[test]
    fn a_stop_is_seen_while_its_program_runs() {
        let at = FUDE
            .iter()
            .position(|s| *s == Step::Type("asktest stop > n61.out 2>&1; echo $? >> n61.out\n"));
        let steps = &FUDE[at.unwrap() + 1..];
        let pressed = Step::Type("\n");
        assert_eq!(steps[..3], [LIMIT, out("n61.out: wait"), pressed]);
        let program = include_str!("../../user-std/llmfake/src/bin/asktest.rs");
        let (_, asked) = program.split_once("const SILENT: &str = \"").unwrap();
        let asked = asked.split('"').next().unwrap();
        ends(
            &steps[3..],
            "llmfake: left during the silence, asked 20 bytes",
            asked,
        );
        let (tag, text) = ("checker", "n61.out: asktest: the question was stopped");
        assert_eq!(
            steps[7..12],
            [
                LIMIT,
                Step::Await { tag, text },
                pressed,
                LIMIT,
                out("n61.out: 0")
            ]
        );
        assert_eq!(FUDE.iter().filter(|s| **s == pressed).count(), 2);
    }

    /// The list changes only when `asktest` has said where the model was, and nothing but a look at
    /// the list tells `asktest` to go on. So the question comes after the change, whatever the time
    /// each takes. It is the last change: no step after it reads the list.
    #[test]
    fn the_place_changes_between_the_list_and_the_question() {
        let at = |step: Step| FUDE.iter().position(|s| *s == step).unwrap();
        let (tag, text) = ("llmfake", "llmfake: answered another question");
        let forbidden = at(Step::Forbid { tag, text });
        let typed = at(Step::Type("asktest place > n62.out 2>&1 &\n"));
        let told = at(out("n62.out: asktest: fake is at The test server"));
        let changed = at(Step::Type(
            "tr -d T < /etc/models.toml > m.toml; cat m.toml | sudo tee /etc/models.toml; \
             echo $? > n63.out\n",
        ));
        let (tag, text) = (
            "checker",
            "n62.out: asktest: the model may have changed or moved; nothing was sent",
        );
        let refused = at(Step::Await { tag, text });
        assert!(forbidden < typed && typed < told && told < changed && changed < refused);
        assert_eq!(refused, FUDE.len() - 1);
        assert_eq!(
            FUDE[changed + 1..refused],
            [
                LIMIT,
                BOX,
                Step::Type(PASSWORD),
                LIMIT,
                TEE_GRANTED,
                LIMIT,
                out("n63.out: 0"),
                LIMIT
            ]
        );
        // Only the places and the comments have a `T`.
        let listed = include_str!("../../user/testconf/models.toml");
        for line in listed.lines().filter(|line| line.contains('T')) {
            assert!(
                line.starts_with("# ") || line.starts_with("place = \"The "),
                "{line}"
            );
        }
        assert!(listed.contains("place = \"The test server\"\n"));
    }

    /// The lines that `ask` and `asktest` print in the steps after `n53.out`, in the source of
    /// whoever writes them. Those of `ask -l` are of a host test that runs it over the disk's list.
    #[test]
    fn ask_steps_say_what_the_programs_say() {
        let said = |file: &str| -> Vec<&str> {
            let texts = files().into_iter().flat_map(|(_, said)| said);
            texts.filter_map(|text| text.strip_prefix(file)).collect()
        };
        let tests = include_str!("../../user-std/llmfake/tests/llmd.rs");
        let (_, listed) = tests.split_once("const LIST: &str = \"\\\n").unwrap();
        let (listed, _) = listed.split_once("\n\";").unwrap();
        let mut lines: Vec<&str> = listed.lines().collect();
        lines.push("0");
        assert_eq!(said("n54.out: "), lines);
        assert!(lines.contains(&"plain: plain http is not allowed for this address"));

        let errors = include_str!("../../frameworks/ai/src/error.rs");
        let ask = include_str!("../../user-std/tools/src/ask.rs");
        let program = include_str!("../../user-std/llmfake/src/bin/asktest.rs");
        assert!(ask.contains("format!(\"ask: {}\", reason(e))"));
        assert!(program.contains("format!(\"asktest: {why}\")"));
        for (kind, line, name) in [
            ("Busy", said("n57.out: ")[1], "ask: "),
            ("Stopped", said("n61.out: ")[1], "asktest: "),
            ("PlaceChanged", said("n62.out: ")[1], "asktest: "),
        ] {
            let (_, of_kind) = errors.split_once(&format!("Error::{kind} => ")).unwrap();
            let words = of_kind.split('"').nth(1);
            assert_eq!(line.strip_prefix(name), words, "{kind}");
        }
        assert!(program.contains("\"asktest: {} is at {}\""));

        let server = include_str!("../../user-std/llmfake/src/lib.rs");
        assert!(server.contains("\"left during the silence, asked {} bytes\""));
        assert!(server.contains("(\"another question\", "));
        assert!(server.contains("format!(\"answered {name}\")"));
    }

    /// `llmd` and the server are up before the first question, and `llmd`'s log tells nothing
    /// of a question or an answer from then on. The steps after it await lines of the same tag, so
    /// a log without any would not pass.
    #[test]
    fn llmd_logs_no_words() {
        let asks = asks();
        let (forbidden, rest) = asks.split_at(4);
        let words = ["fake model", "log line", "twee", "Payload Too Large"];
        for (step, text) in forbidden.iter().zip(words) {
            let tag = "llmd";
            assert_eq!(*step, Step::Forbid { tag, text });
            assert!(!asks.contains(&Step::Allow { tag, text }));
        }
        let first = rest
            .iter()
            .position(|s| matches!(s, Step::Type(_)))
            .unwrap();
        assert_eq!(rest[first], Step::Type(ASK_HELLO));
        for (tag, text) in [
            ("llmd", "llmd: serving /svc/llm"),
            ("llmfake", "llmfake: ready"),
        ] {
            assert!(rest[..first].contains(&Step::Await { tag, text }), "{text}");
        }
        let awaited = rest
            .iter()
            .filter(|s| matches!(s, Step::Await { tag: "llmd", .. }));
        assert_eq!(awaited.count(), 2);
    }

    /// After Ctrl+C the next question is typed only when the server has seen `llmd` leave and
    /// `llmd` has said that the answer ended, which it does as it frees the place. Both
    /// have [`FREED_S`], so a place that is freed late fails there: the time that typing takes
    /// cannot hide it. The answer to the next question does not show it: a user may have two
    /// answers, so it would come beside one that has not ended.
    #[test]
    fn a_broken_off_answer_frees_its_place() {
        for (line, said, next) in [
            (
                "ask endless > n47.out 2>&1\n",
                "n47.out: more",
                "ask hello > n48.out 2>&1; echo $? >> n48.out\n",
            ),
            (
                "ask silent > n50.out 2>&1\n",
                "n50.out: wait",
                "ask hello > n51.out 2>&1; echo $? >> n51.out\n",
            ),
        ] {
            let typed = FUDE.iter().position(|s| *s == Step::Type(line)).unwrap();
            let ctrl_c = typed
                + FUDE[typed..]
                    .iter()
                    .position(|s| *s == Step::Monitor("sendkey ctrl-c"))
                    .unwrap();
            assert_eq!(FUDE[ctrl_c - 1], out(said));
            let steps = &FUDE[ctrl_c + 1..];
            if line.starts_with("ask silent ") {
                ends(
                    steps,
                    "llmfake: left during the silence, asked 6 bytes",
                    "silent",
                );
            } else {
                let left = Step::Expect {
                    tag: "llmfake",
                    text: "llmfake: client left",
                };
                let ended = Step::Await {
                    tag: "llmd",
                    text: ", cancelled",
                };
                let freed = Step::Within(FREED_S);
                assert_eq!(steps[..4], [freed, left, freed, ended]);
                // An `Await` is met by an earlier line too, and no answer before this one ended so.
                assert_eq!(FUDE.iter().filter(|s| **s == ended).count(), 1);
            }
            let after = FUDE[ctrl_c..].iter().find(|s| matches!(s, Step::Type(_)));
            assert_eq!(after, Some(&Step::Type(next)));
        }
        // Less than what would end a broken connection without anybody's help.
        assert!(FREED_S < 30);
    }

    /// The steps of `ask` over a log as it should be, and over logs with one fault each, which must
    /// not pass.
    #[test]
    fn a_wrong_answer_never_passes() {
        let steps: Vec<Step> = asks()
            .iter()
            .filter(|s| !matches!(s, Step::Within(_)))
            .copied()
            .collect();
        let mut log = vec![
            ("llmd", "llmd: serving /svc/llm".to_owned()),
            ("llmfake", "llmfake: ready".to_owned()),
        ];
        // So long was the text that `ask` sends before the question in a boot. Any number has to do, as it has
        // the place of the model in it. `asktest` sends none.
        const OF_ASK: usize = 457;
        let mut returns = 0;
        for (line, said) in files() {
            let said = said.iter().map(|text| ("checker", text.to_string()));
            // The later steps: what the services log comes first, since the next step waits for it.
            let left = |words: usize, before: usize| {
                let left = format!("llmfake: left during the silence, asked {words} bytes");
                let asked = before + words;
                let ended = format!("llmd: fake: {asked} bytes, 5 bytes, 3 s, cancelled");
                vec![("llmfake", left), ("llmd", ended)]
            };
            let services = if line.starts_with("kill $p ") {
                left("silent one".len(), OF_ASK)
            } else if line.starts_with("kill $q ") {
                left("silent other".len(), OF_ASK)
            } else if line == "\n" {
                returns += 1;
                if returns == 1 {
                    left("silent until stopped".len(), 0)
                } else {
                    vec![]
                }
            } else if line.starts_with("tr ") {
                vec![
                    ("dispd", "prompt on 2".into()),
                    (
                        "privd",
                        "run-as-root tee for shelltest: granted (password)".into(),
                    ),
                ]
            } else {
                vec![]
            };
            log.extend(services);
            log.extend(said);
            // The last file of a line: the one that changes the list makes another on the way.
            let Some((_, file)) = line.rsplit_once(" > ") else {
                continue;
            };
            let file = file.split([' ', '\n']).next().unwrap();
            if file == "n53.out" {
                log.push(("llmfake", "llmfake: listed its model".into()));
            }
            let (server, llmd) = match file {
                "n45.out" => ("", "0 bytes, 0 s, failed"),
                "n47.out" => ("client left", "50 bytes, 1 s, cancelled"),
                "n50.out" => (
                    "left during the silence, asked 6 bytes",
                    "5 bytes, 0 s, cancelled",
                ),
                "n46.out" | "n49.out" => continue,
                // These ask nothing, are refused, or have not ended.
                _ if file > "n53.out" && file != "n59.out" => continue,
                "n53.out" => (
                    "answered hello, with reasoning_effort low, temperature 0.8, top_p 0.95, \
                     top_k 20",
                    "26 bytes, 0 s, whole",
                ),
                _ => ("answered hello", "26 bytes, 0 s, whole"),
            };
            if server.is_empty() {
                let alert = "tlsfake: 8445: no request: received fatal alert: UnknownCA";
                log.push(("tlsfake", alert.into()));
            } else {
                log.push(("llmfake", format!("llmfake: {server}")));
            }
            let words = line
                .split(" > ")
                .next()
                .unwrap()
                .split(' ')
                .next_back()
                .unwrap();
            let asked = OF_ASK + words.len();
            log.push(("llmd", format!("llmd: fake: {asked} bytes, {llmd}")));
        }
        let passes = |log: &[(&str, String)]| {
            let lines: Vec<String> = log
                .iter()
                .map(|(tag, text)| format!(" 1.000  {tag}  {text}"))
                .collect();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            qemu::replay(&steps, crate::NET_PEERS_FAIL_ON, &lines) == Ok(true)
        };
        assert!(passes(&log));
        // The last line ends the script, so a line put before it is one that a boot still reads.
        assert!(!passes(&log[..log.len() - 1]));
        // Any line of a file missing, or of the servers that is awaited.
        for (i, (tag, text)) in log.iter().enumerate() {
            let needed = *tag == "checker"
                || text.ends_with("UnknownCA")
                || text.contains(" left")
                || text.ends_with(", cancelled")
                || text.ends_with("listed its model")
                || text.ends_with("top_k 20")
                || ["dispd", "privd"].contains(tag)
                || i < 2;
            let mut without = log.clone();
            without.remove(i);
            assert_eq!(passes(&without), !needed, "without {text}");
        }
        // An answer that is another, or a line more.
        for (from, to) in [
            (
                "n42.out: één, twee, drie",
                "n42.out: \u{fffd}\u{fffd}n, twee, drie",
            ),
            (
                "n48.out: Hello from the fake model.",
                "n48.out: ask: the model service is busy; try again in a moment",
            ),
            ("n48.out: 0", "n48.out: 1"),
            (
                "n54.out: plain: plain http is not allowed for this address",
                "n54.out: plain: address is missing",
            ),
            // The third answer came, and the first did not make room for the next.
            (
                "n57.out: ask: the model service is busy; try again in a moment",
                "n57.out: Hello from the fake model.",
            ),
            (
                "n59.out: Hello from the fake model.",
                "n59.out: ask: the model service is busy; try again in a moment",
            ),
            // The earlier question did not go along.
            (
                "n67.out: ask: asking fake on this computer, with 1 earlier question",
                "n67.out: ask: asking fake on this computer",
            ),
            ("n68.out: -rw-------", "n68.out: -rw-r--r--"),
            // Ctrl+C ended the program, and not the answer.
            (
                "llmd: fake: 463 bytes, 5 bytes, 0 s, cancelled",
                "llmd: fake: 463 bytes, 5 bytes, 0 s, whole",
            ),
            // The stop ended the program's wait, and not the answer.
            (
                "llmd: fake: 20 bytes, 5 bytes, 3 s, cancelled",
                "llmd: fake: 20 bytes, 5 bytes, 3 s, failed",
            ),
            (
                "n61.out: asktest: the question was stopped",
                "n61.out: asktest: the model service stopped in the middle",
            ),
            (
                "n62.out: asktest: the model may have changed or moved; nothing was sent",
                "n62.out: asktest: the question was taken",
            ),
            (
                "n52.out: ask: The test server answered 413 Payload Too Large",
                "n52.out: ask: The test server: Connection reset by peer",
            ),
        ] {
            let mut wrong = log.clone();
            wrong
                .iter_mut()
                .find(|(_, text)| text == from)
                .expect(from)
                .1 = to.into();
            assert!(!passes(&wrong), "{to}");
        }
        for (tag, text) in [
            ("llmd", "llmd: hello: Hello from the fake model."),
            ("llmd", "llmd: echo log line"),
            (
                "llmd",
                "llmd: The test server answered 413 Payload Too Large",
            ),
            (
                "tlsfake",
                "tlsfake: 8445 /v1/chat/completions: 0 bytes in 1 ms, handshake 1 ms",
            ),
            // The line that is for a terminal only.
            ("checker", "n65.out: \r\u{1b}[Kask: waiting, 3 s\r"),
            // The question for the old place came to a server.
            ("llmfake", "llmfake: answered another question"),
            ("llmfake", "llmfake: FAIL accept: no"),
            ("init", "llmfake crashed (exit code: 1)"),
        ] {
            let mut more = log.clone();
            more.insert(log.len() - 1, (tag, text.into()));
            assert!(!passes(&more), "{text}");
            // Those of `tlsfake` count from the question on that must not reach it.
            if tag == "tlsfake" {
                let first = log
                    .iter()
                    .position(|(_, text)| text.starts_with("n45.out: "));
                let mut more = log.clone();
                more.insert(first.unwrap(), (tag, text.into()));
                assert!(!passes(&more), "{text}");
            }
        }
    }
}
