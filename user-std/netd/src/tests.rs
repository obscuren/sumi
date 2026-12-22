//! Host tests of `netd`'s decisions (milestone 2 plan, Task 5).

use sumi_abi::{
    Error, HANDLE_KIND_CHANNEL, HANDLE_KIND_STREAM, HandleInfo, STREAM_ONE_WAY, StreamInfo, rights,
};
use sumi_proto::net::{FileState, Proto};
use sumi_proto::{BUSY, Status, from_error};

use crate::access::{ListenGrant, ListenGrants, Senders, may_bind};
use crate::conf::{IfaceConf, Static, parse};
use crate::configure::{FileRead, Settings};
use crate::ends::{Held, check_tcp_ends};
use crate::limits::{BUFFERS_PER_APP, Ledger, SOCKETS_PER_APP, SOCKETS_TOTAL};
use crate::peers::{PEERS_MAX, PeerSet};
use crate::ports::{EPHEMERAL_FIRST, EPHEMERAL_LAST, Ephemeral};

fn invalid() -> Status {
    from_error(Error::Invalid)
}

fn denied() -> Status {
    from_error(Error::AccessDenied)
}

fn no_memory() -> Status {
    from_error(Error::NoMemory)
}

#[test]
fn conf_parses_the_three_forms_and_refuses_the_rest() {
    // No file: `net0 = dhcp`.
    let none = parse("").expect("empty parses");
    assert_eq!(
        none.get("net0"),
        Some(&IfaceConf::Dhcp {
            dns: vec![],
            fallback: None,
        })
    );

    let conf = parse(
        "# comment line\n\
         net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 1.1.1.1   # trailing\n\
         \n\
         net1 = dhcp\n\
         net2 = dhcp fallback static 192.168.1.9/16\n",
    )
    .expect("parses");
    assert_eq!(
        conf.get("net0"),
        Some(&IfaceConf::Static(Static {
            addr: [10, 0, 2, 15],
            prefix: 24,
            gateway: Some([10, 0, 2, 2]),
            dns: vec![[10, 0, 2, 3], [1, 1, 1, 1]],
        }))
    );
    assert_eq!(
        conf.get("net1"),
        Some(&IfaceConf::Dhcp {
            dns: vec![],
            fallback: None,
        })
    );
    assert_eq!(
        conf.get("net2"),
        Some(&IfaceConf::Dhcp {
            dns: vec![],
            fallback: Some(Static {
                addr: [192, 168, 1, 9],
                prefix: 16,
                gateway: None,
                dns: vec![],
            })
        })
    );
    // A file that names only net1 leaves net0 on DHCP.
    let only1 = parse("net1 = static 10.1.1.1/8\n").expect("parses");
    assert_eq!(
        only1.get("net0"),
        Some(&IfaceConf::Dhcp {
            dns: vec![],
            fallback: None,
        })
    );

    // Each bad line is refused with its line number.
    for (text, line) in [
        ("eth0 = dhcp\n", 1),
        ("lo = dhcp\n", 1),
        ("net0 dhcp\n", 1),
        ("\nnet0 = bootp\n", 2),
        ("net0 = static 10.0.2.15\n", 1),
        ("net0 = static 10.0.2.15/33\n", 1),
        ("net0 = static 10.0.2.256/24\n", 1),
        ("net0 = static 10.0.2/24\n", 1),
        ("net0 = static 10.0.2.15/24 gateway\n", 1),
        ("net0 = static 10.0.2.15/24 dns\n", 1),
        (
            "net0 = static 10.0.2.15/24 dns 1.1.1.1 2.2.2.2 3.3.3.3 4.4.4.4\n",
            1,
        ),
        ("net0 = static 10.0.2.15/24 mtu 1500\n", 1),
        (
            "net0 = static 10.0.2.15/24 gateway 10.0.2.2 gateway 10.0.2.3\n",
            1,
        ),
        ("net0 = dhcp fallback\n", 1),
        ("net0 = dhcp fallback dhcp\n", 1),
        ("net0 = dhcp extra\n", 1),
        ("net0 = dhcp\nnet0 = dhcp\n", 2),
        ("net0 =\n", 1),
        ("net0 = static 127.0.0.5/8\n", 1),
        ("net0 = static 0.1.2.3/8\n", 1),
        ("net0 = static 224.0.0.1/4\n", 1),
        ("net0 = static 255.255.255.255/32\n", 1),
        ("net0 = static 10.0.2.15/24 gateway 127.0.0.1\n", 1),
        ("net0 = static 10.0.2.15/24 gateway 255.255.255.255\n", 1),
        ("net0 = static 10.0.2.15/24 dns 0.0.0.0\n", 1),
        ("net0 = static 10.0.2.15/24 dns 224.0.0.251\n", 1),
        ("net0 = dhcp fallback static 127.0.0.2/8\n", 1),
        ("net0 = down\n", 1),
        ("net0 = down down dhcp\n", 1),
        ("net0 = dhcp down\n", 1),
        ("net0 = static 10.0.2.15/24 down\n", 1),
        ("net0 = Down dhcp\n", 1),
        ("net0 = up dhcp\n", 1),
    ] {
        let e = parse(text).expect_err(text);
        assert_eq!(e.line, line, "{text:?}: {e:?}");
    }
}

/// Task 8: the text `netd` writes back reads as the settings it wrote, for every form, and
/// [`crate::conf::save`] replaces the file through a `.new` file renamed over it.
#[test]
fn conf_text_round_trips_and_saves() {
    let text = "net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 1.1.1.1\n\
                net1 = dhcp\n\
                net2 = dhcp fallback static 192.168.1.9/16 dns 127.0.0.53\n\
                net3 = dhcp fallback static 172.16.0.2/12 gateway 172.16.0.1\n";
    let conf = parse(text).expect("parses");
    let written = conf.text();
    assert_eq!(parse(&written).expect("its own text parses"), conf);
    assert!(written.starts_with('#'));
    let mut changed = conf.clone();
    changed.set(
        "net0",
        IfaceConf::Dhcp {
            dns: vec![],
            fallback: None,
        },
    );
    assert_eq!(parse(&changed.text()).unwrap(), changed);
    assert_ne!(changed, conf);
    // An interface marked down reads back down, its setting kept; one not marked is up.
    let down =
        parse("net0 = down static 10.0.2.15/24\nnet1 = down dhcp\nnet2 = dhcp\n").expect("parses");
    assert!(down.is_down("net0") && down.is_down("net1") && !down.is_down("net2"));
    assert!(!conf.is_down("net0"));
    assert_eq!(
        down.get("net0"),
        Some(&IfaceConf::Static(Static {
            addr: [10, 0, 2, 15],
            prefix: 24,
            gateway: None,
            dns: vec![],
        }))
    );
    let written_down = down.text();
    assert!(written_down.contains("net0 = down static 10.0.2.15/24\n"));
    assert!(written_down.contains("net1 = down dhcp\n"));
    assert!(written_down.contains("net2 = dhcp\n"));
    assert_eq!(parse(&written_down).unwrap(), down);
    // Marking net0 down with no line for it writes its DHCP default, down; a new setting
    // keeps the mark; up again drops the word.
    let mut marked = parse("").unwrap();
    marked.set_down("net0", true);
    assert!(marked.is_down("net0"));
    assert_eq!(marked.text().lines().nth(1), Some("net0 = down dhcp"));
    marked.set(
        "net0",
        IfaceConf::Dhcp {
            dns: vec![],
            fallback: None,
        },
    );
    assert!(marked.is_down("net0"));
    marked.set_down("net0", false);
    assert!(!marked.is_down("net0"));
    assert_eq!(marked.text().lines().nth(1), Some("net0 = dhcp"));
    assert_eq!(parse(&marked.text()).unwrap(), marked);
    // An empty file's settings write a file with no line, which reads as DHCP on net0.
    let empty = parse("").unwrap();
    assert_eq!(parse(&empty.text()).unwrap(), empty);

    let dir = std::env::temp_dir().join(format!("netd-conf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("net.conf");
    std::fs::write(&path, "net0 = dhcp\n").unwrap();
    crate::conf::save(&path, &written).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    assert!(!dir.join("net.conf.new").exists());
    // A save that fails (here the rename: a directory is in the way) leaves no `.new` file.
    let blocked = dir.join("blocked.conf");
    std::fs::create_dir_all(blocked.join("inside")).unwrap();
    assert!(crate::conf::save(&blocked, &written).is_err());
    assert!(!dir.join("blocked.conf.new").exists());
    assert!(blocked.join("inside").is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Milestone 3 Task 5: `dhcp dns D …` takes the address from DHCP and the DNS servers from
/// the line (one to three, the DNS rule); it may follow `down` and come before
/// `fallback static …`, and reads back as written.
#[test]
fn dhcp_with_dns_servers_parses_and_round_trips() {
    let conf = parse(
        "net0 = dhcp dns 127.0.0.1
         net1 = down dhcp dns 10.0.2.3 1.1.1.1 8.8.8.8
         net2 = dhcp dns 9.9.9.9 fallback static 192.168.1.9/16 gateway 192.168.1.1 dns 192.168.1.1
",
    )
    .expect("parses");
    assert_eq!(
        conf.get("net0"),
        Some(&IfaceConf::Dhcp {
            dns: vec![[127, 0, 0, 1]],
            fallback: None,
        })
    );
    assert!(!conf.is_down("net0"));
    assert_eq!(
        conf.get("net1"),
        Some(&IfaceConf::Dhcp {
            dns: vec![[10, 0, 2, 3], [1, 1, 1, 1], [8, 8, 8, 8]],
            fallback: None,
        })
    );
    assert!(conf.is_down("net1"));
    assert_eq!(
        conf.get("net2"),
        Some(&IfaceConf::Dhcp {
            dns: vec![[9, 9, 9, 9]],
            fallback: Some(Static {
                addr: [192, 168, 1, 9],
                prefix: 16,
                gateway: Some([192, 168, 1, 1]),
                dns: vec![[192, 168, 1, 1]],
            }),
        })
    );
    let written = conf.text();
    assert!(written.contains("net0 = dhcp dns 127.0.0.1\n"), "{written}");
    assert!(written.contains("net1 = down dhcp dns 10.0.2.3 1.1.1.1 8.8.8.8\n"));
    assert!(written.contains(
        "net2 = dhcp dns 9.9.9.9 fallback static 192.168.1.9/16 gateway 192.168.1.1 dns \
         192.168.1.1\n"
    ));
    assert_eq!(parse(&written).expect("its own text parses"), conf);

    for text in [
        "net0 = dhcp dns\n",
        "net0 = dhcp dns fallback static 10.0.0.2/8\n",
        "net0 = dhcp dns 1.1.1.1 2.2.2.2 3.3.3.3 4.4.4.4\n",
        "net0 = dhcp dns 0.0.0.0\n",
        "net0 = dhcp dns 224.0.0.251\n",
        "net0 = dhcp dns 1.1.1.1 dns 2.2.2.2\n",
        "net0 = dhcp dns 1.1.1.1 fallback\n",
        "net0 = dhcp dns 1.1.1.1 extra\n",
        "net0 = dhcp fallback static 10.0.0.2/8 dns 1.1.1.1 dhcp dns 2.2.2.2\n",
        "net0 = dhcp dns 1.1.1.1 down\n",
    ] {
        let e = parse(text).expect_err(text);
        assert_eq!(e.line, 1, "{text:?}: {e:?}");
    }
}

#[test]
fn per_app_limits_hold() {
    let mut ledger = Ledger::new();
    let first: Vec<_> = (0..SOCKETS_PER_APP)
        .map(|_| ledger.open(1).expect("within the app's share"))
        .collect();
    // Socket 65 of app 1 is `NO_MEMORY`; app 2 still opens its first.
    assert_eq!(ledger.open(1), Err(no_memory()));
    let other = ledger.open(2).expect("another app");
    // Closing one gives app 1 room again.
    ledger.close(first[0]);
    let again = ledger.open(1).expect("room after a close");
    ledger.close(again);
    ledger.close(other);
    for id in &first[1..] {
        ledger.close(*id);
    }
    assert_eq!(ledger.open_count(), 0);

    // The total: 512 sockets over many apps, then `BUSY`.
    let mut all = Vec::new();
    for app in 0..(SOCKETS_TOTAL / SOCKETS_PER_APP) as u64 {
        for _ in 0..SOCKETS_PER_APP {
            all.push(ledger.open(100 + app).expect("within the total"));
        }
    }
    assert_eq!(all.len(), SOCKETS_TOTAL);
    assert_eq!(ledger.open(9999), Err(BUSY));

    // Buffers: within the app's 4 MiB, over it refused and nothing charged.
    let mut l = Ledger::new();
    let a = l.open(5).unwrap();
    let b = l.open(5).unwrap();
    assert_eq!(BUFFERS_PER_APP, 4 << 20);
    l.charge_buffers(a, 3 << 20).expect("3 MiB fits");
    assert_eq!(l.charge_buffers(b, 2 << 20), Err(no_memory()));
    assert_eq!(l.buffers(5), 3 << 20);
    l.charge_buffers(b, 1 << 20).expect("exactly 4 MiB fits");
    assert_eq!(l.charge_buffers(b, 1), Err(no_memory()));
    // Another app has its own 4 MiB.
    let c = l.open(6).unwrap();
    l.charge_buffers(c, 4 << 20).expect("its own share");
    // Closing a socket gives its buffers back.
    l.close(a);
    assert_eq!(l.buffers(5), 1 << 20);
    l.charge_buffers(b, 3 << 20).expect("room again");
    // An id no longer open is refused, and closing it twice changes nothing.
    assert_eq!(l.charge_buffers(a, 1), Err(invalid()));
    l.close(a);
    assert_eq!(l.buffers(5), 4 << 20);
}

#[test]
fn ephemeral_ports_skip_used_and_wrap() {
    assert_eq!((EPHEMERAL_FIRST, EPHEMERAL_LAST), (49152, 65535));
    let range = usize::from(EPHEMERAL_LAST - EPHEMERAL_FIRST) + 1;
    // A draw probes upward past ports in use and wraps after the last: with one port free,
    // every draw finds it, wherever it lands.
    let mut e = Ephemeral::new(12345);
    for free in [EPHEMERAL_FIRST, EPHEMERAL_FIRST + 1, 60000, EPHEMERAL_LAST] {
        for _ in 0..20 {
            assert_eq!(e.next(|p| p != free), Some(free));
        }
    }
    // Ports in use are never handed out.
    for _ in 0..1000 {
        let p = e.next(|p| p % 2 == 0).unwrap();
        assert_eq!(p % 2, 1);
    }
    // Every port in range, never one outside it.
    for _ in 0..range * 2 {
        let p = e.next(|_| false).unwrap();
        assert!((EPHEMERAL_FIRST..=EPHEMERAL_LAST).contains(&p));
    }
    // All in use: none.
    assert_eq!(e.next(|_| true), None);
    // A huge seed, or a zero one, still lands in range and still draws.
    for seed in [u64::MAX, 0] {
        let mut e = Ephemeral::new(seed);
        let a = e.next(|_| false).unwrap();
        let b = e.next(|_| false).unwrap();
        assert!((EPHEMERAL_FIRST..=EPHEMERAL_LAST).contains(&a));
        assert!((EPHEMERAL_FIRST..=EPHEMERAL_LAST).contains(&b));
    }
}

#[test]
fn ephemeral_ports_are_not_sequential() {
    // NET9 (milestone 3 plan, decision 3): each port is drawn at random (RFC 6056's simple
    // random selection), so the next port cannot be guessed from the last.
    for seed in [1, 12345, u64::MAX] {
        let mut e = Ephemeral::new(seed);
        let mut last = e.next(|_| false).unwrap();
        let mut sequential = 0;
        for _ in 0..100 {
            let p = e.next(|_| false).unwrap();
            if p == last.wrapping_add(1) || (last == EPHEMERAL_LAST && p == EPHEMERAL_FIRST) {
                sequential += 1;
            }
            last = p;
        }
        assert!(
            sequential < 5,
            "seed {seed}: {sequential} of 100 draws were sequential"
        );
    }
}

#[test]
fn udp_peer_set_evicts_the_oldest() {
    assert_eq!(PEERS_MAX, 64);
    let mut set = PeerSet::new();
    // Nothing outside reaches a socket that has sent to nobody.
    assert!(!set.admits([10, 0, 2, 3], 53));
    set.sent_to([10, 0, 2, 3], 53);
    assert!(set.admits([10, 0, 2, 3], 53));
    // The port matters, and so does the address.
    assert!(!set.admits([10, 0, 2, 3], 54));
    assert!(!set.admits([10, 0, 2, 4], 53));
    // Sending to a peer again adds no second entry.
    set.sent_to([10, 0, 2, 3], 53);
    assert_eq!(set.len(), 1);

    let peer = |i: usize| ([10, 0, (i / 256) as u8, (i % 256) as u8], 1000);
    // A partly filled set sent to again keeps one entry per peer, and the peers sent to again
    // become the most recent: filling it then evicts the others first.
    let mut set = PeerSet::new();
    for i in 0..10 {
        let (a, p) = peer(i);
        set.sent_to(a, p);
    }
    for i in 0..5 {
        let (a, p) = peer(i);
        set.sent_to(a, p);
    }
    assert_eq!(set.len(), 10);
    for i in 10..PEERS_MAX + 5 {
        let (a, p) = peer(i);
        set.sent_to(a, p);
    }
    assert_eq!(set.len(), PEERS_MAX);
    for i in 0..5 {
        let (a, p) = peer(i);
        assert!(set.admits(a, p), "peer {i} was sent to again");
    }
    for i in 5..10 {
        let (a, p) = peer(i);
        assert!(!set.admits(a, p), "peer {i} is the oldest");
    }

    let mut set = PeerSet::new();
    for i in 0..PEERS_MAX {
        let (a, p) = peer(i);
        set.sent_to(a, p);
    }
    let (a0, p0) = peer(0);
    let (a1, p1) = peer(1);
    assert!(set.admits(a0, p0));
    // Sending to peer 0, the oldest, again makes it the most recent: the 65th peer then evicts
    // peer 1, not peer 0.
    set.sent_to(a0, p0);
    assert_eq!(set.len(), PEERS_MAX);
    let (a64, p64) = peer(PEERS_MAX);
    set.sent_to(a64, p64);
    assert!(
        set.admits(a0, p0),
        "a peer sent to again is the most recent"
    );
    assert!(
        !set.admits(a1, p1),
        "the oldest peer's late reply is refused"
    );
    assert!(set.admits(a64, p64));
    assert_eq!(set.len(), PEERS_MAX);

    // `connect` narrows to one peer.
    set.connect([10, 0, 2, 2], 7);
    assert!(set.admits([10, 0, 2, 2], 7));
    assert!(!set.admits(a1, p1));
    assert!(!set.admits([10, 0, 2, 2], 8));
    // Sending elsewhere does not widen a connected socket.
    set.sent_to(a1, p1);
    assert!(!set.admits(a1, p1));
}

/// A handle shown in a `Bind` is a listen grant only if `handle_info` says it is a channel end
/// whose peer is a grant end `netd` serves, made for the socket's app (owner's ruling of
/// 2026-12-20, invariants H9, NET4); anything else is no grant, and a gone grant is none.
#[test]
fn listen_grant_is_recognised_by_its_peer_and_app() {
    let tcp22 = ListenGrant {
        proto: Proto::Tcp,
        port: 22,
    };
    let mut grants = ListenGrants::new();
    grants.served(40, 7, tcp22);
    let end = |kind, id, peer| {
        Ok(HandleInfo {
            kind,
            rights: 0,
            id,
            peer,
        })
    };
    assert_eq!(
        grants.shown(end(HANDLE_KIND_CHANNEL, 41, 40), 7),
        Some(tcp22)
    );
    // Another app's socket: no grant ("good only for the named app").
    assert_eq!(grants.shown(end(HANDLE_KIND_CHANNEL, 41, 40), 8), None);
    // netd's own end (its id, not its peer, is 40), another channel, a stream end with that
    // peer, no peer, a handle the kernel refused: none.
    assert_eq!(grants.shown(end(HANDLE_KIND_CHANNEL, 40, 41), 7), None);
    assert_eq!(grants.shown(end(HANDLE_KIND_CHANNEL, 43, 42), 7), None);
    assert_eq!(grants.shown(end(HANDLE_KIND_STREAM, 41, 40), 7), None);
    assert_eq!(grants.shown(end(HANDLE_KIND_CHANNEL, 41, 0), 7), None);
    assert_eq!(grants.shown(Err(Error::BadHandle), 7), None);
    grants.gone(40);
    assert!(grants.is_empty());
    assert_eq!(grants.shown(end(HANDLE_KIND_CHANNEL, 41, 40), 7), None);
}

#[test]
fn bind_needs_a_grant_outside_loopback() {
    let ifaces = [[10, 0, 2, 15]];
    let any = [0, 0, 0, 0];
    let net0 = [10, 0, 2, 15];
    let tcp8080 = ListenGrant {
        proto: Proto::Tcp,
        port: 8080,
    };
    let udp5353 = ListenGrant {
        proto: Proto::Udp,
        port: 5353,
    };
    // Loopback, any port, either protocol: free, and any (local) sender reaches it.
    for addr in [[127, 0, 0, 1], [127, 1, 2, 3]] {
        for proto in [Proto::Tcp, Proto::Udp] {
            assert_eq!(may_bind(addr, 8080, proto, &ifaces, None), Ok(Senders::Any));
            assert_eq!(may_bind(addr, 0, proto, &ifaces, None), Ok(Senders::Any));
        }
    }
    // 0.0.0.0 or net0's address without a grant: `ACCESS_DENIED`.
    for addr in [any, net0] {
        assert_eq!(
            may_bind(addr, 8080, Proto::Tcp, &ifaces, None),
            Err(denied())
        );
        assert_eq!(
            may_bind(addr, 5353, Proto::Udp, &ifaces, None),
            Err(denied())
        );
        // A TCP listener on an ephemeral port is still reachable from outside.
        assert_eq!(may_bind(addr, 0, Proto::Tcp, &ifaces, None), Err(denied()));
        // A UDP socket on an ephemeral port is a client: it takes replies only from peers it
        // sent to (NET4), so it needs no grant; an unrelated grant does not widen it.
        assert_eq!(
            may_bind(addr, 0, Proto::Udp, &ifaces, None),
            Ok(Senders::PeersOnly)
        );
        assert_eq!(
            may_bind(addr, 0, Proto::Udp, &ifaces, Some(&udp5353)),
            Ok(Senders::PeersOnly)
        );
        // The grant's exact protocol and port, and then any sender.
        assert_eq!(
            may_bind(addr, 8080, Proto::Tcp, &ifaces, Some(&tcp8080)),
            Ok(Senders::Any)
        );
        assert_eq!(
            may_bind(addr, 5353, Proto::Udp, &ifaces, Some(&udp5353)),
            Ok(Senders::Any)
        );
        assert_eq!(
            may_bind(addr, 8081, Proto::Tcp, &ifaces, Some(&tcp8080)),
            Err(denied())
        );
        assert_eq!(
            may_bind(addr, 8080, Proto::Udp, &ifaces, Some(&tcp8080)),
            Err(denied())
        );
        assert_eq!(
            may_bind(addr, 0, Proto::Tcp, &ifaces, Some(&tcp8080)),
            Err(denied())
        );
        // A grant for port 0 is no grant.
        let tcp0 = ListenGrant {
            proto: Proto::Tcp,
            port: 0,
        };
        assert_eq!(
            may_bind(addr, 0, Proto::Tcp, &ifaces, Some(&tcp0)),
            Err(denied())
        );
    }
    // An interface holding an address in 127/8 still needs a grant for it (review I1).
    let odd = [[127, 0, 0, 5]];
    assert_eq!(
        may_bind([127, 0, 0, 5], 22, Proto::Tcp, &odd, None),
        Err(denied())
    );
    assert_eq!(
        may_bind([127, 0, 0, 1], 22, Proto::Tcp, &odd, None),
        Ok(Senders::Any)
    );
    // An address that is none of the machine's: `INVALID`, grant or not.
    for addr in [
        [10, 0, 2, 16],
        [8, 8, 8, 8],
        [224, 0, 0, 1],
        [255, 255, 255, 255],
    ] {
        assert_eq!(
            may_bind(addr, 8080, Proto::Tcp, &ifaces, None),
            Err(invalid())
        );
        assert_eq!(
            may_bind(addr, 8080, Proto::Tcp, &ifaces, Some(&tcp8080)),
            Err(invalid())
        );
    }
    // With no interface address yet (DHCP pending), only loopback and 0.0.0.0 exist.
    assert_eq!(
        may_bind(net0, 8080, Proto::Tcp, &[], Some(&tcp8080)),
        Err(invalid())
    );
    assert_eq!(
        may_bind(any, 8080, Proto::Tcp, &[], Some(&tcp8080)),
        Ok(Senders::Any)
    );
}

fn info(id: u64, end: u32, flags: u32, rights: u32) -> StreamInfo {
    StreamInfo {
        id,
        end,
        flags,
        rights,
        reserved: 0,
    }
}

const ONE_WAY: u32 = STREAM_ONE_WAY as u32;
const WRITE_END: u32 = rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
const READ_END: u32 = rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

#[test]
fn connect_refuses_bad_stream_ends() {
    let rx = info(1, 0, ONE_WAY, WRITE_END);
    let tx = info(2, 1, ONE_WAY, READ_END);
    assert_eq!(check_tcp_ends(&rx, &tx), Ok(()));
    // Narrowed further but still with what netd needs: fine.
    let rx_bare = info(1, 0, ONE_WAY, rights::WRITE | rights::WAIT);
    let tx_bare = info(2, 1, ONE_WAY, rights::READ | rights::WAIT);
    assert_eq!(check_tcp_ends(&rx_bare, &tx_bare), Ok(()));
    for (rx, tx, why) in [
        (
            info(1, 0, ONE_WAY, WRITE_END),
            info(1, 1, ONE_WAY, READ_END),
            "the same stream",
        ),
        (info(1, 0, 0, WRITE_END), tx, "a two-way receive stream"),
        (rx, info(2, 1, 0, READ_END), "a two-way send stream"),
        (
            info(2, 1, ONE_WAY, READ_END),
            info(1, 0, ONE_WAY, WRITE_END),
            "swapped ends",
        ),
        (
            info(1, 0, ONE_WAY, rights::WRITE | rights::DUPLICATE),
            tx,
            "rx without WAIT",
        ),
        (
            rx,
            info(2, 1, ONE_WAY, rights::READ | rights::TRANSFER),
            "tx without WAIT",
        ),
        (
            info(1, 0, ONE_WAY, WRITE_END | rights::READ),
            tx,
            "an extra READ on the write end",
        ),
        (
            rx,
            info(2, 1, ONE_WAY, READ_END | rights::WRITE),
            "an extra WRITE on the read end",
        ),
        (
            info(1, 0, ONE_WAY, WRITE_END | rights::MANAGE),
            tx,
            "a foreign right",
        ),
        (info(1, 0, ONE_WAY, rights::WAIT), tx, "rx without WRITE"),
        (rx, info(2, 1, ONE_WAY, rights::WAIT), "tx without READ"),
        (info(1, 0, ONE_WAY | 2, WRITE_END), tx, "an unknown flag"),
    ] {
        assert_eq!(check_tcp_ends(&rx, &tx), Err(invalid()), "{why}");
    }
}

#[test]
fn stream_ends_held_twice_are_refused() {
    let mut held = Held::new();
    let a = [
        info(1, 0, ONE_WAY, WRITE_END),
        info(2, 1, ONE_WAY, READ_END),
    ];
    held.admit(&a).expect("new ids");
    // Another socket's Connect or Accept handing either id again: refused, nothing kept.
    let b = [
        info(3, 0, ONE_WAY, WRITE_END),
        info(2, 1, ONE_WAY, READ_END),
    ];
    assert_eq!(held.admit(&b), Err(invalid()));
    assert!(!held.holds(3), "a refused admit keeps nothing");
    let c = [
        info(1, 0, ONE_WAY, WRITE_END),
        info(4, 1, ONE_WAY, READ_END),
    ];
    assert_eq!(held.admit(&c), Err(invalid()));
    // One list naming an id twice is refused too.
    let d = [
        info(5, 0, ONE_WAY, WRITE_END),
        info(5, 0, ONE_WAY, WRITE_END),
    ];
    assert_eq!(held.admit(&d), Err(invalid()));
    assert!(!held.holds(5));
    // Once released, the id is admitted again.
    held.release(2);
    held.admit(&b).expect("released id admitted again");
    assert!(held.holds(1) && held.holds(2) && held.holds(3));
}

/// Owner's answer (21 December 2026): a leading zero is refused everywhere, since some C
/// libraries read `010` as octal. `010.0.2.15` on line 2 refuses the whole file with line 2,
/// in an address, a gateway or a DNS server alike; a lone `0` is no leading zero.
#[test]
fn leading_zero_refuses_the_file() {
    let e = parse("net0 = dhcp\nnet1 = static 010.0.2.15/24\n").unwrap_err();
    assert_eq!(e.line, 2);
    assert_eq!(e.why, "bad address");
    for line in [
        "net0 = static 10.0.2.015/24",
        "net0 = static 10.00.2.15/24",
        "net0 = static 10.0.2.15/24 gateway 10.0.2.02",
        "net0 = dhcp dns 01.1.1.1",
        "net0 = dhcp fallback static 192.168.001.9/16",
    ] {
        assert_eq!(parse(line).map_err(|e| e.line), Err(1), "{line}");
    }
    assert!(parse("net0 = static 10.0.2.0/16 gateway 10.0.0.1 dns 10.0.0.3\n").is_ok());
    let (file, why) = FileRead::of(
        "/etc/net.conf",
        Ok("net0 = dhcp\nnet1 = static 010.0.2.15/24\n".into()),
    );
    assert_eq!(file, FileRead::Refused { line: 2 });
    assert_eq!(
        why.as_deref(),
        Some("netd: /etc/net.conf line 2: bad address; net0 uses DHCP")
    );
    assert_eq!(
        Settings::new(file).file_state(),
        FileState::Refused { line: 2 }
    );
}

/// A file refused at the start (decision 2): `Status` says `Refused` with its line, and the
/// defaults run (`net0` on DHCP, up). A file that cannot be read is `Refused` with line 0.
#[test]
fn refused_file_is_reported() {
    let (file, why) = FileRead::of(
        "/etc/net.conf",
        Ok("# mine\nnet0 = static 10.0.2.15/24\nnet0 = dhcp\n".into()),
    );
    assert_eq!(file, FileRead::Refused { line: 3 });
    assert_eq!(
        why.as_deref(),
        Some("netd: /etc/net.conf line 3: interface named twice; net0 uses DHCP")
    );
    let settings = Settings::new(file);
    assert_eq!(settings.file_state(), FileState::Refused { line: 3 });
    assert_eq!(settings.running(), &parse("").unwrap());
    assert!(!settings.running().is_down("net0"));
    let (file, why) = FileRead::of(
        "/etc/net.conf",
        Err(std::io::ErrorKind::PermissionDenied.into()),
    );
    assert_eq!(file, FileRead::Refused { line: 0 });
    let why = why.unwrap();
    assert!(
        why.starts_with("netd: cannot read /etc/net.conf: ") && why.ends_with("; net0 uses DHCP"),
        "{why}"
    );
    assert_eq!(
        Settings::new(file).file_state(),
        FileState::Refused { line: 0 }
    );
    // Read: the same as itself.
    let (file, why) = FileRead::of("/etc/net.conf", Ok("net0 = down dhcp # by hand\n".into()));
    assert_eq!(why, None);
    let settings = Settings::new(file);
    assert_eq!(settings.file_state(), FileState::Same);
    assert!(settings.running().is_down("net0"));
}

/// No `/etc/net.conf`: `Status` says `Missing` and the defaults run.
#[test]
fn missing_file_is_missing() {
    let (file, why) = FileRead::of("/etc/net.conf", Err(std::io::ErrorKind::NotFound.into()));
    assert_eq!((&file, why), (&FileRead::Missing, None));
    let settings = Settings::new(file);
    assert_eq!(settings.file_state(), FileState::Missing);
    assert_eq!(settings.running(), &parse("").unwrap());
}

/// Owner's answer, as the coordinator ruled it: the prefix length is no exception. `/024`
/// on line 2 refuses the whole file with line 2, as `010.0.2.15` does, in a static line and in
/// a fallback alike; `/0` itself (and any one-digit prefix) stays valid.
#[test]
fn leading_zero_prefix_refuses_the_file() {
    let e = parse("net0 = dhcp\nnet1 = static 10.0.2.15/024\n").unwrap_err();
    assert_eq!((e.line, e.why), (2, "bad prefix length"));
    for line in [
        "net0 = static 10.0.2.15/08",
        "net0 = static 10.0.2.15/00",
        "net0 = dhcp fallback static 192.168.1.9/016",
    ] {
        assert_eq!(parse(line).map_err(|e| e.line), Err(1), "{line}");
    }
    for line in [
        "net0 = static 10.0.2.15/0",
        "net0 = static 10.0.2.15/8",
        "net0 = static 10.0.2.15/24",
        "net0 = static 10.0.2.15/30",
    ] {
        assert!(parse(line).is_ok(), "{line}");
    }
    let (file, _) = FileRead::of(
        "/etc/net.conf",
        Ok("net0 = dhcp\nnet1 = static 10.0.2.15/024\n".into()),
    );
    assert_eq!(file, FileRead::Refused { line: 2 });
}

/// R3: `answer_ping = yes|no` is one key of the file, lowercase exactly, at most once; any
/// other value refuses the file, naming the line.
#[test]
fn answer_ping_parses() {
    assert!(
        parse("").unwrap().answer_ping(),
        "pings are answered by default"
    );
    assert!(parse("answer_ping = yes\n").unwrap().answer_ping());
    assert!(!parse("answer_ping = no\n").unwrap().answer_ping());
    assert!(
        !parse("net0 = dhcp\nanswer_ping=no # quiet\n")
            .unwrap()
            .answer_ping()
    );
    for bad in ["maybe", "", "No", "YES", "true", "no yes"] {
        let e = parse(&format!("net0 = dhcp\nanswer_ping = {bad}\n")).unwrap_err();
        assert_eq!(
            (e.line, e.why),
            (2, "answer_ping: expected yes or no"),
            "{bad:?}"
        );
    }
    let e = parse("answer_ping = no\nanswer_ping = no\n").unwrap_err();
    assert_eq!((e.line, e.why), (2, "answer_ping named twice"));
}

/// R3: the text of the running settings keeps `answer_ping = no` (so `net save` keeps it)
/// and says nothing for the default; the setting is part of `same_settings`, so `Status`
/// shows a file that differs in it.
#[test]
fn text_keeps_answer_ping() {
    let quiet = parse("net0 = dhcp\nanswer_ping = no\n").unwrap();
    let text = quiet.text();
    assert!(text.lines().any(|l| l == "answer_ping = no"), "{text}");
    assert_eq!(parse(&text).unwrap(), quiet);
    assert!(
        !parse("answer_ping = yes\n")
            .unwrap()
            .text()
            .contains("answer_ping")
    );
    let loud = parse("net0 = dhcp\n").unwrap();
    assert!(!loud.text().contains("answer_ping"));
    assert!(!quiet.same_settings(&loud));
    assert!(quiet.same_settings(&parse("answer_ping = no\n").unwrap()));
    assert!(loud.same_settings(&parse("answer_ping = yes\n").unwrap()));
    assert_eq!(
        Settings::new(FileRead::Read(quiet.clone())).file_state(),
        FileState::Same
    );
    assert_eq!(
        Settings::new(FileRead::Missing).file_state(),
        FileState::Missing
    );
}

/// An Ethernet frame carrying an IPv4 packet of protocol `proto` to `dst`, whose payload
/// starts with `icmp_type` (the header's length field says `ihl` words).
fn ipv4_frame(proto: u8, icmp_type: u8, dst: [u8; 4], ihl: usize) -> Vec<u8> {
    let mut f = vec![0u8; 14 + ihl * 4 + 8];
    f[12..14].copy_from_slice(&[0x08, 0x00]);
    f[14] = 0x40 | ihl as u8;
    f[14 + 9] = proto;
    f[14 + 12..14 + 16].copy_from_slice(&[10, 0, 2, 2]);
    f[14 + 16..14 + 20].copy_from_slice(&dst);
    f[14 + ihl * 4] = icmp_type;
    f
}

/// R3: only an IPv4 echo request is dropped, when answers are off or it was sent to a
/// broadcast address.
#[test]
fn drops_echo_request_matches_only_requests_to_us() {
    use crate::echo::drops_echo_request;
    let bc: &[[u8; 4]] = &[[255, 255, 255, 255], [10, 0, 2, 255]];
    let us = [10, 0, 2, 15];
    let request = ipv4_frame(1, 8, us, 5);
    assert!(drops_echo_request(&request, false, bc));
    assert!(!drops_echo_request(&request, true, bc));
    // Options before the ICMP header.
    assert!(drops_echo_request(&ipv4_frame(1, 8, us, 6), false, bc));
    // A reply, another type, another protocol: never.
    for f in [
        ipv4_frame(1, 0, us, 5),
        ipv4_frame(1, 3, us, 5),
        ipv4_frame(17, 8, us, 5),
        ipv4_frame(6, 8, us, 5),
    ] {
        assert!(!drops_echo_request(&f, false, bc));
        assert!(!drops_echo_request(&f, true, bc));
    }
    // Another address with answers on: not ours to drop.
    assert!(!drops_echo_request(
        &ipv4_frame(1, 8, [10, 0, 3, 9], 5),
        true,
        bc
    ));
    // Not IPv4 (ARP, IPv6), short frames, a header length that points past the frame.
    let mut arp = request.clone();
    arp[12..14].copy_from_slice(&[0x08, 0x06]);
    assert!(!drops_echo_request(&arp, false, bc));
    let mut v6 = request.clone();
    v6[12..14].copy_from_slice(&[0x86, 0xdd]);
    assert!(!drops_echo_request(&v6, false, bc));
    for n in [0, 13, 14, 33, 34] {
        assert!(!drops_echo_request(&request[..n], false, bc), "{n}");
    }
    let mut long = request.clone();
    long[14] = 0x4f;
    assert!(!drops_echo_request(&long, false, bc));
}

/// With answers off a request is dropped whatever its destination, one that is not this
/// machine's included: smoltcp would not answer that one, but need not see it either.
#[test]
fn echo_requests_elsewhere_are_dropped_when_off() {
    use crate::echo::{broadcasts, drops_echo_request};
    let bc = broadcasts(Some(([10, 0, 2, 15], 24)));
    for dst in [[10, 0, 2, 99], [10, 0, 3, 9], [8, 8, 8, 8], [224, 0, 0, 1]] {
        assert!(drops_echo_request(&ipv4_frame(1, 8, dst, 5), false, &bc));
        assert!(!drops_echo_request(&ipv4_frame(1, 8, dst, 5), true, &bc));
    }
}

/// The broadcast addresses of an interface: always 255.255.255.255, and its network's, which
/// a /31 and a /32 do not have.
#[test]
fn broadcasts_of_an_interface() {
    use crate::echo::broadcasts;
    const ALL: [u8; 4] = [255; 4];
    assert_eq!(broadcasts(None), [ALL]);
    for (prefix, own) in [
        (24, Some([10, 0, 2, 255])),
        (8, Some([10, 255, 255, 255])),
        (30, Some([10, 0, 2, 7])),
        (31, None),
        (32, None),
        (0, None),
    ] {
        let want: Vec<[u8; 4]> = [Some(ALL), own].into_iter().flatten().collect();
        assert_eq!(broadcasts(Some(([10, 0, 2, 5], prefix))), want, "{prefix}");
    }
    assert_eq!(
        broadcasts(Some(([127, 0, 0, 1], 8))),
        [ALL, [127, 255, 255, 255]]
    );
}

/// NET4 and NET10 at the frame: a source in 127/8 or one of the interface's own addresses is
/// forged, whatever the protocol and header length; a neighbour's is not, nor anything that
/// is no IPv4 packet or ends before its source address does.
#[test]
fn forged_source_reads_only_ipv4_sources() {
    use crate::device::forged_source;
    let own = [[10, 0, 2, 15]];
    let from = |src: [u8; 4], proto, ihl| {
        let mut f = ipv4_frame(proto, 8, [10, 0, 2, 15], ihl);
        f[26..30].copy_from_slice(&src);
        f
    };
    for (src, forged) in [
        ([127, 0, 0, 1], true),
        ([127, 255, 255, 255], true),
        ([10, 0, 2, 15], true),
        ([126, 255, 255, 255], false),
        ([128, 0, 0, 1], false),
        ([10, 0, 2, 14], false),
        ([10, 0, 2, 16], false),
        ([0, 0, 0, 0], false),
    ] {
        for (proto, ihl) in [(1, 5), (6, 5), (17, 5), (17, 15)] {
            assert_eq!(
                forged_source(&from(src, proto, ihl), &own),
                forged,
                "{src:?}"
            );
        }
    }
    // With no address only 127/8 is forged.
    assert!(!forged_source(&from([10, 0, 2, 15], 17, 5), &[]));
    assert!(forged_source(&from([127, 0, 0, 1], 17, 5), &[]));
    let whole = from([127, 0, 0, 1], 17, 5);
    for n in [0, 13, 14, 26, 29] {
        assert!(!forged_source(&whole[..n], &own), "{n}");
    }
    assert!(forged_source(&whole[..30], &own));
    // ARP and IPv6 carry their addresses elsewhere.
    for ethertype in [[0x08, 0x06], [0x86, 0xdd]] {
        let mut other = whole.clone();
        other[12..14].copy_from_slice(&ethertype);
        assert!(!forged_source(&other, &own));
    }
}

/// R3: a request to a broadcast address is dropped whatever `answer_ping` says.
#[test]
fn broadcast_echo_always_dropped() {
    use crate::echo::drops_echo_request;
    let bc: &[[u8; 4]] = &[[255, 255, 255, 255], [10, 0, 2, 255]];
    for dst in [[255, 255, 255, 255], [10, 0, 2, 255]] {
        for answer in [true, false] {
            assert!(drops_echo_request(&ipv4_frame(1, 8, dst, 5), answer, bc));
        }
    }
    // Only the interface's own broadcast addresses are listed.
    assert!(!drops_echo_request(
        &ipv4_frame(1, 8, [10, 0, 3, 255], 5),
        true,
        bc
    ));
    // Replies to a broadcast are not requests.
    assert!(!drops_echo_request(
        &ipv4_frame(1, 0, [255, 255, 255, 255], 5),
        true,
        bc
    ));
}

/// A gateway that is not another machine on the interface's own network is refused, in the
/// file with its line and in a `Configure` (`INVALID`, nothing changed): the interface's
/// address itself, one outside the network (so any with a /32), and the network's own and
/// broadcast addresses, which a /31 has none of.
#[test]
fn gateway_must_be_another_machine_on_the_network() {
    use crate::configure::{FileRead, Settings, apply};
    use crate::iface::Stack;
    use sumi_proto::net::{Configure, Setting};
    const WHY: &str = "the gateway is not another machine on the interface's network";
    let cases: [([u8; 4], u8, [u8; 4], bool); 15] = [
        ([10, 0, 2, 15], 24, [10, 0, 2, 2], true),
        ([10, 0, 2, 15], 24, [10, 0, 2, 254], true),
        ([10, 0, 2, 15], 24, [10, 0, 3, 1], false),
        ([10, 0, 2, 15], 24, [192, 168, 1, 1], false),
        ([10, 0, 2, 15], 24, [10, 0, 2, 15], false),
        ([10, 0, 2, 15], 24, [10, 0, 2, 0], false),
        ([10, 0, 2, 15], 24, [10, 0, 2, 255], false),
        ([10, 0, 2, 15], 16, [10, 0, 3, 0], true),
        ([10, 0, 2, 5], 30, [10, 0, 2, 6], true),
        ([10, 0, 2, 5], 30, [10, 0, 2, 7], false),
        ([10, 0, 2, 4], 31, [10, 0, 2, 5], true),
        ([10, 0, 2, 5], 31, [10, 0, 2, 4], true),
        ([10, 0, 2, 4], 32, [10, 0, 2, 5], false),
        ([10, 0, 2, 4], 32, [10, 0, 2, 4], false),
        ([10, 0, 2, 15], 0, [192, 168, 1, 1], true),
    ];
    for (addr, prefix, gateway, ok) in cases {
        let dotted = crate::iface::dotted;
        let fixed = format!("{}/{prefix} gateway {}", dotted(addr), dotted(gateway));
        for setting in ["static", "down static", "dhcp fallback static"] {
            let text = format!("# mine\nnet0 = {setting} {fixed}\n");
            match parse(&text) {
                Ok(_) => assert!(ok, "{text}"),
                Err(e) => assert!(!ok && (e.line, e.why) == (2, WHY), "{text}{e:?}"),
            }
        }
        let mut stack = Stack::new(&parse("").unwrap(), 1, 0);
        let mut settings = Settings::new(FileRead::Missing);
        let before = settings.running().clone();
        let asked = Configure {
            iface: "net0".into(),
            setting: Setting::Static {
                addr,
                prefix,
                gateway: Some(gateway),
                dns: vec![],
            },
        };
        let answer = apply(&mut stack, &mut settings, &asked, 0);
        if ok {
            assert_eq!(answer, Ok(true), "{fixed}");
        } else {
            assert_eq!(answer, Err(invalid()), "{fixed}");
            assert_eq!(settings.running(), &before);
            assert_eq!(stack.net0_conf(), before.get("net0").unwrap());
        }
    }
}

/// A file an earlier `netd` wrote with a gateway it now refuses: the whole file is refused at
/// that line, so `net0` uses DHCP and `answer_ping` is its default, and `Save` leaves the file
/// as it is until someone corrects it.
#[test]
fn file_with_an_unreachable_gateway_is_kept() {
    use crate::configure::{FileRead, Outcome, Settings, save};
    let text = "# Written by netd on net save: the settings running then.\n\
                net0 = static 10.0.2.15/24 gateway 10.0.3.1\n\
                answer_ping = no\n";
    let (file, line) = FileRead::of("/etc/net.conf", Ok(text.into()));
    assert_eq!(file, FileRead::Refused { line: 2 });
    assert_eq!(
        line.as_deref(),
        Some(
            "netd: /etc/net.conf line 2: the gateway is not another machine on the \
             interface's network; net0 uses DHCP"
        )
    );
    let mut settings = Settings::new(file);
    assert!(settings.running().same_settings(&parse("").unwrap()));
    let mut writes = 0;
    let saved = save(&mut settings, |_| {
        writes += 1;
        Ok(())
    });
    assert_eq!(saved, Outcome::Failed("refused at boot (line 2)".into()));
    assert_eq!(writes, 0);
}
