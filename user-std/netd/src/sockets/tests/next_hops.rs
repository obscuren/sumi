//! NET11 through the sockets: a next hop that does not answer holds up only what is sent to
//! it, whichever program sent it, and `net0` keeps working across everything that can happen
//! to its address and its driver.

use smoltcp::wire::{DhcpMessageType, DhcpPacket, DhcpRepr};

use super::*;

/// A machine on the wire that is there, but was never talked to.
const LIVE: Ipv4 = [10, 0, 2, 50];
/// An address on the network that no machine has.
const ABSENT: Ipv4 = [10, 0, 2, 99];
const GATEWAY: Ipv4 = [10, 0, 2, 2];

/// A harness whose wire answers for every address but those `absent` names.
fn wired(file: &str, absent: fn(Ipv4) -> bool) -> H {
    let mut h = H::with_net0_file(file);
    h.clock = false;
    let w = h.wire.as_mut().unwrap();
    w.iface.set_any_ip(true);
    w.absent = absent;
    h
}

/// Only 10.0.2.1 to 10.0.2.98 are there.
fn above_98(a: Ipv4) -> bool {
    a[..3] != [10, 0, 2] || a[3] > 98
}

fn udp(h: &mut H, u: Handle, addr: Ipv4, bytes: &[u8]) -> Status {
    let t = h.send(u, datagram(addr, 53, bytes), &[]);
    h.status(u, t)
}

/// The IPv4 frames that went to `dst` on the wire.
fn frames_to(h: &H, dst: Ipv4) -> Vec<&[u8]> {
    let frames = &h.wire.as_ref().unwrap().frames;
    let ip = frames.iter().filter(|(_, f)| f[12..14] == [0x08, 0x00]);
    ip.filter(|(_, f)| f[30..34] == dst)
        .map(|(_, f)| &f[..])
        .collect()
}

/// When `hop` was asked for, in milliseconds since `since`.
fn asks(h: &H, hop: Ipv4, since: u64) -> Vec<u64> {
    let frames = &h.wire.as_ref().unwrap().frames;
    let arp = frames.iter().filter(|(_, f)| f[12..14] == [0x08, 0x06]);
    arp.filter(|(at, f)| *at >= since && f[20..22] == [0, 1] && f[38..42] == hop)
        .map(|(at, _)| (at - since) / MS)
        .collect()
}

/// Whatever another program sends to addresses nobody has (one ping left open, one a second, a
/// ping to a new address every 100 ms, twenty at a time), a machine nobody has talked to yet is
/// reached at once by a datagram, a connection and an echo, and the pings are lost, never
/// refused.
#[test]
fn an_absent_hop_holds_up_nobody_else() {
    for pings in ["one", "steady", "ever new", "a flood"] {
        for kind in [Kind::Udp, Kind::TcpStream, Kind::Echo] {
            let mut h = wired("net0 = static 10.0.2.15/16 gateway 10.0.2.2\n", above_98);
            let e = h.socket_for(APP + 1, Kind::Echo).unwrap();
            let mut next = 0u16;
            for step in 0..60u64 {
                let (count, new) = match pings {
                    "one" => (u16::from(step == 0), false),
                    "steady" => (u16::from(step % 10 == 0), false),
                    "ever new" => (1, true),
                    _ => (20, true),
                };
                for _ in 0..count {
                    next += 1;
                    let [hi, lo] = next.to_be_bytes();
                    let to = if new { [10, 0, 3 + hi, lo] } else { ABSENT };
                    assert_eq!(echo_to(&mut h, e, to, next), OK, "{pings} {next}");
                }
                if step == 25 {
                    match kind {
                        Kind::Udp => {
                            let u = h.socket(kind);
                            assert_eq!(udp(&mut h, u, LIVE, b"query"), OK);
                        }
                        Kind::Echo => {
                            let e = h.socket(kind);
                            assert_eq!(echo_to(&mut h, e, LIVE, 1), OK);
                        }
                        _ => {
                            h.connect(LIVE, 80, 4096);
                        }
                    }
                    assert!(!frames_to(&h, LIVE).is_empty(), "{pings}, {kind:?}");
                }
                h.advance(100 * MS);
            }
        }
    }
}

/// Eight programs that send to new addresses all the time do not stop what an open connection
/// writes afterwards.
#[test]
fn an_open_connection_outlasts_a_scan() {
    let mut h = wired("net0 = static 10.0.2.15/16 gateway 10.0.2.2\n", above_98);
    let w = h.wire.as_mut().unwrap();
    let mut server = crate::tcp::Opts::default().socket(Which::Net0);
    server.listen(80).unwrap();
    let server = w.sockets.add(server);
    let scanners: Vec<Handle> = (1..=8)
        .map(|i| h.socket_for(APP + i, Kind::Udp).unwrap())
        .collect();
    let (c, _, tx, _) = h.connect(LIVE, 80, 4096);
    assert_eq!(h.events(c)[0].0, net::CONNECTED);
    let mut n = 0u32;
    for step in 0..50 {
        for u in &scanners {
            for _ in 0..4 {
                n += 1;
                let [_, _, hi, lo] = n.to_be_bytes();
                let mut m = datagram([10, 0, 3 + hi, lo], 53, b"q");
                set_txid(&mut m, 100_000 + n).unwrap();
                let inbox = h.fake.inbox.entry(u.0).or_default();
                inbox.push_back((m, vec![]));
            }
        }
        if step == 25 {
            let (bytes, _) = h.fake.streams.get_mut(&tx.0).unwrap();
            bytes.extend(b"hello");
        }
        h.advance(100 * MS);
        if step == 25 {
            let w = h.wire.as_mut().unwrap();
            assert_eq!(w.sockets.get::<tcp::Socket>(server).recv_queue(), 5);
        }
    }
}

/// Twelve machines that are there but were never talked to all get what is sent to them in the
/// same turn: from one socket and from a socket each, for datagrams and for echoes.
#[test]
fn new_neighbours_are_all_reached_at_once() {
    let all: Vec<Ipv4> = (50..62).map(|n| [10, 0, 2, n]).collect();
    for (kind, proto) in [(Kind::Udp, 17), (Kind::Echo, 1)] {
        for one in [true, false] {
            let mut h = wired(NET0_STATIC, |_| false);
            let first = h.socket(kind);
            let mut socks = vec![first];
            for (n, &dst) in all.iter().enumerate() {
                if n > 0 && !one {
                    socks.push(h.socket(kind));
                }
                let c = *socks.last().unwrap();
                let status = match kind {
                    Kind::Echo => echo_to(&mut h, c, dst, n as u16),
                    _ => udp(&mut h, c, dst, b"query"),
                };
                assert_eq!(status, OK);
            }
            assert_eq!(on_the_wire(&h, proto), all, "{kind:?}, one: {one}");
            if kind == Kind::Echo {
                let got: Vec<u16> = socks.iter().flat_map(|&c| echo_replies(&h, c)).collect();
                assert_eq!(got, (0..12).collect::<Vec<u16>>(), "one: {one}");
            }
        }
    }
}

/// What waits for a machine that answers the last of the three asks, 2 s after the first, all
/// goes out, in order: a socket's full buffer of echoes and of datagrams, empty ones among
/// them. If it answers none of them it is lost, and the next packet asks again.
#[test]
fn packets_wait_for_an_answer_to_three_asks() {
    for (answered_after, kept) in [(1_900, true), (2_100, false)] {
        let mut h = wired(NET0_STATIC, |_| true);
        let e = h.socket(Kind::Echo);
        let u = h.socket(Kind::Udp);
        for seq in 0..echo::ECHO_PACKETS as u16 {
            assert_eq!(echo_to(&mut h, e, GATEWAY, seq), OK);
        }
        let payload = |i: usize| vec![i as u8; i % 3];
        for i in 0..udps::UDP_PACKETS {
            assert_eq!(udp(&mut h, u, GATEWAY, &payload(i)), OK, "{i}");
        }
        for _ in 0..answered_after / 100 {
            h.advance(100 * MS);
        }
        assert!(frames_to(&h, GATEWAY).is_empty());
        h.wire.as_mut().unwrap().absent = |_| false;
        for _ in 0..10 {
            h.advance(100 * MS);
        }
        let sent: Vec<Vec<u8>> = frames_to(&h, GATEWAY)
            .into_iter()
            .filter(|f| f[23] == 17)
            .map(|f| f[42..].to_vec())
            .collect();
        if kept {
            let all: Vec<u16> = (0..echo::ECHO_PACKETS as u16).collect();
            assert_eq!(echo_replies(&h, e), all);
            let all: Vec<Vec<u8>> = (0..udps::UDP_PACKETS).map(payload).collect();
            assert_eq!(sent, all);
        } else {
            assert!(sent.is_empty() && echo_replies(&h, e).is_empty());
            assert_eq!(echo_to(&mut h, e, GATEWAY, 100), OK);
            assert_eq!(echo_replies(&h, e), [100]);
        }
    }
}

/// An absent hop is asked for at most once a second, three times; then what waited is dropped
/// and the next packet starts again. That holds however often it is sent to.
#[test]
fn a_hop_is_asked_for_once_a_second() {
    let mut h = wired(NET0_STATIC, above_98);
    let u = h.socket(Kind::Udp);
    let start = h.now;
    assert_eq!(udp(&mut h, u, ABSENT, b"one"), OK);
    for _ in 0..60 {
        h.advance(100 * MS);
    }
    assert_eq!(asks(&h, ABSENT, start), [0, 1_000, 2_000]);
    assert_eq!(h.stack.poll_at(h.now), None, "nothing waits any more");
    let start = h.now;
    for _ in 0..70 {
        for _ in 0..10 {
            assert_eq!(udp(&mut h, u, ABSENT, b"many"), OK);
        }
        h.advance(100 * MS);
    }
    assert_eq!(
        asks(&h, ABSENT, start),
        [0, 1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000]
    );
}

/// A program that fills its share of what may wait, at one hop and in all, loses its own
/// packets; another program's, for the same hop too, all go out.
#[test]
fn a_full_share_is_its_own_programs_loss() {
    let mut h = wired(NET0_STATIC, |_| true);
    let greedy = [h.socket(Kind::Udp), h.socket(Kind::Udp)];
    let other = h.socket_for(APP + 1, Kind::Udp).unwrap();
    for n in 0..3 {
        assert_eq!(udp(&mut h, other, GATEWAY, &[b'o', n]), OK);
        for i in 0..50u8 {
            let elsewhere = [10, 0, 2, 100 + i];
            assert_eq!(udp(&mut h, greedy[1], elsewhere, &[b'g', n, i]), OK);
            assert_eq!(udp(&mut h, greedy[0], GATEWAY, &[b'g', n, i]), OK);
        }
    }
    assert_eq!(udp(&mut h, other, LIVE, b"o"), OK);
    h.wire.as_mut().unwrap().absent = above_98;
    for _ in 0..3 {
        h.advance(1_000 * MS);
    }
    let sent: Vec<Vec<u8>> = frames_to(&h, GATEWAY)
        .into_iter()
        .map(|f| f[42..].to_vec())
        .collect();
    let of_other: Vec<_> = sent.iter().filter(|p| p[0] == b'o').collect();
    assert_eq!(of_other, [b"o\0", b"o\x01", b"o\x02"]);
    let of_greedy = sent.len() - of_other.len();
    assert!(
        (1..=crate::neigh::HELD_PER_HOP).contains(&of_greedy),
        "{of_greedy}"
    );
    assert_eq!(frames_to(&h, LIVE).len(), 1);
}

/// A machine in use is asked for again every 30 s without holding anything up. If it stops
/// answering it is still sent to until 60 s after its last answer, asked three times in that
/// time, and then what is sent to it waits.
#[test]
fn a_known_hop_is_asked_again_while_in_use() {
    let mut h = wired(NET0_STATIC, above_98);
    let u = h.socket(Kind::Udp);
    let start = h.now;
    for n in 1..=100 {
        assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
        assert_eq!(frames_to(&h, LIVE).len(), n, "sent at once");
        h.advance(1_000 * MS);
    }
    assert_eq!(asks(&h, LIVE, start), [0, 30_000, 60_000, 90_000]);
    h.wire.as_mut().unwrap().absent = |_| true;
    // The last answer came at 90 s.
    for n in 101..=150 {
        assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
        assert_eq!(frames_to(&h, LIVE).len(), n, "the old address is used");
        h.advance(1_000 * MS);
    }
    assert_eq!(asks(&h, LIVE, start)[4..], [120_000, 121_000, 122_000]);
    assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
    assert_eq!(frames_to(&h, LIVE).len(), 150, "held");
    assert_eq!(asks(&h, LIVE, start)[7..], [150_000]);
    h.wire.as_mut().unwrap().absent = above_98;
    h.advance(1_000 * MS);
    assert_eq!(frames_to(&h, LIVE).len(), 151);
}

/// smoltcp never misses its one next hop: not after minutes without a turn, and not when every
/// transmit slot is taken at the moment its entry has to be renewed.
#[test]
fn smoltcp_never_asks_after_idling_or_without_slots() {
    let mut h = wired(NET0_STATIC, |_| false);
    let u = h.socket(Kind::Udp);
    assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
    for idle in [29, 31, 59, 61, 600] {
        let (at, sent) = (h.now, frames_to(&h, LIVE).len());
        h.now += idle * 1_000 * MS;
        h.fake.now = h.now;
        assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
        assert_eq!(frames_to(&h, LIVE).len(), sent + 1, "{idle} s");
        assert!(asks(&h, LIVE, at + 1).len() <= 1, "{idle} s");
    }
    // The driver takes frames and gives no slot back.
    let wire = h.wire.take();
    for _ in 0..40 {
        assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
    }
    for _ in 0..70 {
        h.advance(1_000 * MS);
    }
    h.wire = wire;
    let before = frames_to(&h, LIVE).len();
    h.run();
    h.advance(100 * MS);
    assert_eq!(frames_to(&h, LIVE).len(), before + 40);
}

/// The driver comes back on connection `conn`, its card with the address `mac`.
fn driver_back(h: &mut H, conn: u64, mac: [u8; 6]) {
    h.stack.attach(&mut h.fake, Handle(conn)).unwrap();
    let (info, _, _) = last(&h.fake, conn, netdev::GET_INFO);
    let (attach, _, _) = last(&h.fake, conn, netdev::ATTACH_POOL);
    let mut reply = info_reply(&info, true);
    let old = crate::device::testing::MAC;
    let at = reply.windows(6).position(|w| w == old).unwrap();
    reply[at..at + 6].copy_from_slice(&mac);
    h.stack.driver_message(&mut h.fake, &reply, h.now);
    let attached = status_reply(&attach, OK);
    h.stack.driver_message(&mut h.fake, &attached, h.now);
    let w = h.wire.as_mut().unwrap();
    w.conn = conn;
    w.rx_free.clear();
}

/// What waits for a next hop outlasts a driver restart, however long that takes, and leaves
/// with the new card's address; the hop is asked for three times again.
#[test]
fn held_packets_outlast_a_driver_restart() {
    const NEW_MAC: [u8; 6] = [0x52, 0x54, 0, 0, 0, 9];
    let mut h = wired(NET0_STATIC, |_| true);
    let u = h.socket(Kind::Udp);
    assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
    h.advance(1_000 * MS);
    h.stack.driver_gone(&mut h.fake);
    let wire = h.wire.take();
    for _ in 0..20 {
        h.advance(1_000 * MS);
    }
    h.wire = wire;
    let back = h.now;
    driver_back(&mut h, CONN + 1, NEW_MAC);
    h.run();
    h.advance(1_000 * MS);
    h.advance(900 * MS);
    assert!(frames_to(&h, LIVE).is_empty());
    h.wire.as_mut().unwrap().absent = |_| false;
    h.advance(100 * MS);
    assert_eq!(asks(&h, LIVE, back), [0, 1_000, 2_000]);
    let sent = frames_to(&h, LIVE);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0][6..12], NEW_MAC);
}

/// What waits is dropped when `net0` loses its address, by `Down` or a new setting, and
/// routed again when only the gateway changes; a renewed lease changes nothing.
#[test]
fn held_packets_follow_the_address_and_the_gateway() {
    const FAR: Ipv4 = [8, 8, 8, 8];
    let lease = |gateway| crate::iface::Lease {
        addr: OWN,
        prefix: 24,
        gateway: Some(gateway),
        dns: vec![],
        lease_s: 3600,
    };
    let start = |gateway| {
        let mut h = wired("net0 = dhcp\n", |_| true);
        h.stack.take_lease(lease(gateway), h.now);
        let u = h.socket(Kind::Udp);
        assert_eq!(udp(&mut h, u, FAR, b"q"), OK);
        h
    };
    let answered = |h: &mut H| {
        h.wire.as_mut().unwrap().absent = |_| false;
        h.advance(1_000 * MS);
        frames_to(h, FAR).len()
    };
    let mut h = start(GATEWAY);
    h.stack.take_lease(lease(GATEWAY), h.now);
    assert_eq!(answered(&mut h), 1, "a renewed lease");

    let mut h = start([10, 0, 2, 98]);
    h.stack.take_lease(lease(GATEWAY), h.now);
    let now = h.now;
    h.run();
    assert_eq!(asks(&h, GATEWAY, now), [0], "the new gateway is asked for");
    assert_eq!(answered(&mut h), 1, "a new gateway");

    for down in [true, false] {
        let mut h = start(GATEWAY);
        if down {
            // The address comes back, but it was gone in between.
            h.stack.set_down(true, h.now);
            h.stack.set_down(false, h.now);
            h.stack.take_lease(lease(GATEWAY), h.now);
        } else {
            let other = parse("net0 = static 10.0.2.77/24 gateway 10.0.2.2\n").unwrap();
            let other = other.get("net0").unwrap().clone();
            h.stack.reconfigure(other, h.now);
        }
        assert_eq!(answered(&mut h), 0, "down: {down}");
        let u = h.socket(Kind::Udp);
        assert_eq!(udp(&mut h, u, FAR, b"q"), OK);
        assert_eq!(frames_to(&h, FAR).len(), 1, "and it works again");
    }
}

/// A lease is renewed by a packet to its server alone, which waits for the server's ARP answer
/// like any other, whatever the programs are waiting for.
#[test]
fn dhcp_renews_by_unicast() {
    let h = renewed(true);
    let renewals = frames_to(&h, GATEWAY);
    assert_eq!(renewals.len(), 1);
    assert_eq!(renewals[0][34..38], [0, 68, 0, 67]);
}

/// A server whose address nobody answers for is asked by broadcast in the end, from the address
/// that is still ours.
#[test]
fn dhcp_rebinds_by_broadcast() {
    let h = renewed(false);
    assert!(!asks(&h, GATEWAY, 0).is_empty());
    assert!(frames_to(&h, GATEWAY).is_empty());
    let mut all = frames_to(&h, [255; 4]).into_iter();
    let rebinding = all.rfind(|f| f[34..38] == [0, 68, 0, 67]).unwrap();
    assert_eq!(
        (&rebinding[..6], &rebinding[26..30]),
        (&[0xff; 6][..], &OWN[..])
    );
}

/// A lease of 100 s that was renewed once, while a program sent to forty absent machines. The
/// server answers for its address only if `server_there`.
fn renewed(server_there: bool) -> H {
    let mut h = wired("net0 = dhcp\n", |_| true);
    let w = h.wire.as_mut().unwrap();
    let mut server = udps::socket();
    server.bind(67).unwrap();
    let server = w.sockets.add(server);
    let mut requests = 0;
    let greedy = h.socket(Kind::Udp);
    for _ in 0..if server_there { 80 } else { 120 } {
        if !h.stack.frame_addrs().is_empty() {
            for i in 0..40 {
                udp(&mut h, greedy, [10, 0, 2, 100 + i], b"q");
            }
        }
        h.advance(1_000 * MS);
        // The server answers ARP only once it was asked for.
        if server_there && !asks(&h, GATEWAY, 0).is_empty() {
            h.wire.as_mut().unwrap().absent = above_98;
        }
        let w = h.wire.as_mut().unwrap();
        let socket = w.sockets.get_mut::<udp::Socket>(server);
        let Ok((bytes, _)) = socket.recv() else {
            continue;
        };
        let packet = DhcpPacket::new_checked(bytes).unwrap();
        let asked = DhcpRepr::parse(&packet).unwrap();
        let message_type = match asked.message_type {
            DhcpMessageType::Discover => DhcpMessageType::Offer,
            _ => DhcpMessageType::Ack,
        };
        requests += usize::from(message_type == DhcpMessageType::Ack);
        let gateway = Ipv4Address::from(GATEWAY);
        let answer = DhcpRepr {
            message_type,
            your_ip: Ipv4Address::from(OWN),
            server_ip: gateway,
            router: Some(gateway),
            subnet_mask: Some(Ipv4Address::new(255, 255, 255, 0)),
            server_identifier: Some(gateway),
            lease_duration: Some(100),
            requested_ip: None,
            client_identifier: None,
            parameter_request_list: None,
            max_size: None,
            ..asked
        };
        let mut buf = vec![0u8; answer.buffer_len()];
        let mut packet = DhcpPacket::new_unchecked(&mut buf[..]);
        answer.emit(&mut packet).unwrap();
        let to = IpEndpoint::new(ip([255; 4]), 68);
        socket.send_slice(&buf, to).unwrap();
        h.run();
        assert_eq!(h.stack.frame_addrs().len(), requests.min(1));
    }
    assert_eq!(requests, 2, "the lease and its renewal");
    h
}

/// The network's broadcast address works both ways, as it did: a datagram to it goes to every
/// machine, one sent to it reaches a socket, and a packet that claims it as its source is
/// dropped.
#[test]
fn the_networks_broadcast_address_works() {
    const ALL_ON_NET: Ipv4 = [10, 0, 2, 255];
    let mut h = wired(NET0_STATIC, |_| true);
    let u = h.socket(Kind::Udp);
    assert_eq!(udp(&mut h, u, ALL_ON_NET, b"anyone?"), OK);
    let sent = frames_to(&h, ALL_ON_NET);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0][..6], [0xff; 6]);

    for addr in [[0, 0, 0, 0], OWN] {
        let mut h = wired(NET0_STATIC, |_| false);
        let (server, st) = udp_bind(&mut h, addr, 5353, true);
        assert_eq!(st, OK);
        let mut client = udps::socket();
        client.bind(4000).unwrap();
        let to = IpEndpoint::new(ip(ALL_ON_NET), 5353);
        client.send_slice(b"hello", to).unwrap();
        h.wire.as_mut().unwrap().sockets.add(client);
        h.run();
        let got = received_by(&h, server);
        assert_eq!(got.len(), 1, "bound to {addr:?}");
        assert_eq!((got[0].addr, &got[0].bytes[..]), (GATEWAY, &b"hello"[..]));
        assert_eq!(h.local(server), (addr, 5353));
        inject_udp(&mut h, (ALL_ON_NET, 9), 5353, b"forged");
        assert_eq!(received_by(&h, server).len(), 1);
    }
}

/// The broadcast address of 127/8 reaches a socket on `lo`, which smoltcp does not know it for.
#[test]
fn los_broadcast_address_works() {
    let mut h = wired(NET0_STATIC, |_| false);
    let (server, st) = udp_bind(&mut h, [0; 4], 5353, true);
    assert_eq!(st, OK);
    let u = h.socket(Kind::Udp);
    let t = h.send(u, datagram([127, 255, 255, 255], 5353, b"hello"), &[]);
    assert_eq!(h.status(u, t), OK);
    let got = received_by(&h, server);
    assert_eq!((got.len(), got[0].addr), (1, LO));
}

/// `lo` too: packets to addresses of 127/8 that are not ours never hold up 127.0.0.1, nor the
/// machine's own address, however long `lo` was idle.
#[test]
fn other_loopback_addresses_hold_up_nothing() {
    for idle in [0, 90] {
        for pings in [1, 40u8] {
            let mut h = wired(NET0_STATIC, |_| false);
            h.listener(LO, 80, 4, false);
            h.listener([0, 0, 0, 0], 81, 4, true);
            let e = h.socket(Kind::Echo);
            for n in 0..pings {
                assert_eq!(echo_to(&mut h, e, [127, 0, 0, 2 + n], n.into()), OK);
            }
            h.advance(idle * 1_000 * MS);
            for (addr, port) in [(LO, 80), (OWN, 81)] {
                assert_eq!(echo_to(&mut h, e, [127, 0, 0, 2], 99), OK);
                let (c, _, _, _) = h.connect(addr, port, 4096);
                let events = h.events(c);
                assert_eq!(events.len(), 1, "{addr:?} after {idle} s");
                assert_eq!(events[0].0, net::CONNECTED);
                assert_eq!(h.local(c).0, addr, "the source address");
            }
        }
    }
}

/// What anyone is told of `net0` is its real network and gateway, and a connection leaves
/// from its address.
#[test]
fn status_shows_the_real_network() {
    let mut h = wired(NET0_STATIC, |_| true);
    let shown = h.stack.interfaces(h.now);
    assert_eq!(shown[0].addr, Some((LO, 8)));
    assert_eq!(shown[1].addr, Some((OWN, 24)));
    assert_eq!(shown[1].gateway, Some(GATEWAY));
    let (c, _, _, _) = h.connect([8, 8, 8, 8], 80, 4096);
    assert_eq!(h.local(c).0, OWN);
    let row = h.table.rows(None).pop().unwrap();
    assert_eq!((row.local.0, row.peer), (OWN, Some(([8, 8, 8, 8], 80))));
}

/// A connect to an address nobody has ends as it did before `netd` found next hops itself, by
/// its own timeout; until then its SYNs ask for the hop at most once a second.
#[test]
fn a_connect_to_an_absent_address_times_out() {
    let mut h = wired(NET0_STATIC, above_98);
    let start = h.now;
    let (c, _, _, st) = h.connect(ABSENT, 80, 4096);
    assert_eq!(st, OK);
    for step in 0..760 {
        assert!(step >= 749 || h.events(c).is_empty(), "{step}");
        h.advance(100 * MS);
    }
    let events = h.events(c);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, net::ERROR);
    let error = net::Error::decode(&events[0].1).unwrap();
    assert_eq!(error.kind, ErrKind::TimedOut);
    let asks = asks(&h, ABSENT, start);
    assert!(asks.len() >= 6 && asks.windows(2).all(|w| w[1] - w[0] >= 1_000));
}

/// The resets of connections a program gave up count for it too, not for `netd`: they wait in
/// the place of its older packets.
#[test]
fn a_reset_is_its_programs() {
    let mut h = wired(NET0_STATIC, |_| true);
    for _ in 0..30 {
        let (c, _, _, st) = h.connect(LIVE, 80, 4096);
        assert_eq!(st, OK);
        h.fake.peer_closed.push(c.0);
        h.run();
    }
    h.advance(crate::tcp::LINGER_NS - 10 * MS);
    let u = h.socket(Kind::Udp);
    for _ in 0..32 {
        assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
    }
    // They linger no longer.
    h.advance(20 * MS);
    h.wire.as_mut().unwrap().absent = |_| false;
    h.advance(1_000 * MS);
    let sent = frames_to(&h, LIVE);
    let resets = sent.iter().filter(|f| f[23] == 6 && f[47] & 4 != 0);
    assert_eq!(
        (resets.count(), sent.len()),
        (30, crate::neigh::HELD_PER_HOP)
    );
}

/// Datagrams to a port nobody has, from a hundred made-up machines, are answered on `netd`'s
/// share: they are asked for no more than one program's would be, and a program's own new
/// neighbours are all reached at once.
#[test]
fn forged_sources_hold_up_no_program() {
    let mut h = wired("net0 = static 10.0.2.15/16 gateway 10.0.2.2\n", above_98);
    let start = h.now;
    for i in 0..100 {
        inject_udp(&mut h, ([10, 0, 7, i], 4000), 9, b"x");
    }
    let forged = |i: &u8| !asks(&h, [10, 0, 7, *i], start).is_empty();
    assert_eq!(
        (0..100).filter(forged).count(),
        crate::neigh::HOPS_PER_SHARE
    );
    let u = h.socket(Kind::Udp);
    for i in 20..20 + crate::neigh::HOPS_PER_SHARE as u8 {
        assert_eq!(udp(&mut h, u, [10, 0, 2, i], b"q"), OK);
        assert_eq!(frames_to(&h, [10, 0, 2, i]).len(), 1, "{i}");
    }
}

/// A waiting packet counts for the program whose socket sent it: by the connection, the
/// listener or the port, or the echo identifier. What no socket (any more) sent is `netd`'s,
/// and the DHCP client's has its own share.
#[test]
fn a_waiting_packet_is_its_programs() {
    let mut h = wired(NET0_STATIC, |_| false);
    // Each is seen on the wire once the hop answered.
    let share = |h: &H| {
        let frames = h.wire.as_ref().unwrap().frames.iter();
        let ip = frames.filter(|(_, f)| f[12..14] == [8, 0]);
        let last = ip.map(|(_, f)| crate::frames::flow(f)).next_back();
        (last.unwrap(), h.table.share_of(last.unwrap()))
    };
    let u = h.socket_for(APP + 1, Kind::Udp).unwrap();
    assert_eq!(udp(&mut h, u, LIVE, b"q"), OK);
    let (sent, whose) = share(&h);
    assert_eq!(whose, Share::App(APP + 1));
    h.fake.peer_closed.push(u.0);
    h.run();
    assert_eq!(h.table.share_of(sent), Share::Netd, "its socket is closed");
    let e = h.socket_for(APP + 2, Kind::Echo).unwrap();
    assert_eq!(echo_to(&mut h, e, LIVE, 1), OK);
    assert_eq!(share(&h).1, Share::App(APP + 2));
    h.connect(LIVE, 80, 4096);
    assert_eq!(share(&h).1, Share::App(APP));
    h.listener([0, 0, 0, 0], 8080, 4, true);
    let peer = (LIVE, 4000);
    let synack = Flow::Tcp { port: 8080, peer };
    assert_eq!(h.table.share_of(synack), Share::App(APP));
    let peer = (GATEWAY, 67);
    let renewal = Flow::Udp { port: 68, peer };
    assert_eq!(h.table.share_of(renewal), Share::Dhcp);
    assert_eq!(h.table.share_of(Flow::Other), Share::Netd);
}
