use super::*;

const S: u64 = NS_PER_S;
const NET: Net = Net {
    addr: [10, 0, 2, 15],
    prefix: 16,
    gateway: Some([10, 0, 2, 2]),
};
const MAC: Mac = [2, 0, 0, 0, 0, 7];
const A: Share = Share::App(1);
const B: Share = Share::App(2);
/// The number of a packet that only finds machines.
const SCAN: usize = u32::MAX as usize;

fn table() -> Neighbours {
    let mut n = Neighbours::new();
    n.set_net(Some(NET));
    n
}

/// The hop number `i`.
fn hop(i: usize) -> Ipv4 {
    let [hi, lo] = (i as u16).to_be_bytes();
    [10, 0, 100 + hi, lo]
}

/// A packet to `dst`, numbered `tag`.
fn frame(dst: Ipv4, tag: usize) -> Vec<u8> {
    let mut f = vec![0u8; 34];
    f[12] = 8;
    f[14] = 0x45;
    f[26..30].copy_from_slice(&NET.addr);
    f[30..34].copy_from_slice(&dst);
    f.extend((tag as u32).to_be_bytes());
    f
}

fn tag(f: &[u8]) -> usize {
    u32::from_be_bytes(f[34..38].try_into().unwrap()) as usize
}

/// Sends as the device does; whether it could go at once.
fn send(n: &mut Neighbours, share: Share, dst: Ipv4, t: usize, now: u64) -> bool {
    let at_once = send_unchecked(n, share, dst, t, now);
    check(n);
    at_once
}

/// [`send`] for a table so large that checking it each time takes too long.
fn send_unchecked(n: &mut Neighbours, share: Share, dst: Ipv4, t: usize, now: u64) -> bool {
    match n.route(dst, now) {
        Route::Send(_) => true,
        Route::Hold(ip) => {
            n.hold(ip, share, frame(dst, t), now);
            false
        }
        Route::Nowhere => panic!("no way to {dst:?}"),
    }
}

fn asked(n: &mut Neighbours, now: u64) -> Vec<Ipv4> {
    std::iter::from_fn(|| n.next_ask(now, true)).collect()
}

fn released(n: &mut Neighbours) -> Vec<usize> {
    std::iter::from_fn(|| n.next_answered())
        .map(|f| {
            assert_eq!(f[..6], MAC);
            tag(&f)
        })
        .collect()
}

/// The parts of the table agree with one another, and every bound holds.
fn check(n: &Neighbours) {
    let mut held = BTreeMap::<Share, BTreeMap<u64, Ipv4>>::new();
    let mut hops = BTreeMap::<Share, usize>::new();
    let mut idle = 0;
    for (&ip, hop) in &n.hops {
        assert!(hop.held.iter().is_sorted_by_key(|h| h.order));
        for h in &hop.held {
            assert!(h.order < n.next_order);
            held.entry(h.share).or_default().insert(h.order, ip);
        }
        let of = |share| hop.held.iter().filter(|h| h.share == share).count();
        assert!(hop.held.iter().all(|h| of(h.share) <= HELD_PER_HOP));
        // A hop has an address, or somebody has it asked for.
        assert!(hop.known.is_some() != hop.asker.is_some(), "{ip:?}");
        idle += usize::from(hop.idle().is_some());
        if let Some(asker) = hop.asker {
            *hops.entry(asker).or_default() += 1;
            assert!(n.timers.contains(&(hop.asks.due(), ip)));
        } else if !hop.held.is_empty() {
            assert!(n.answered.contains(&ip), "{ip:?} would never be sent to");
        }
        let (room, len) = (hop.held.capacity(), hop.held.len());
        assert!(
            room <= 4 * len || (len > 0 && room <= 8),
            "{room} for {len}"
        );
    }
    for (share, u) in &n.shares {
        assert_eq!(u.held, held.remove(share).unwrap_or_default());
        assert_eq!(u.hops, hops.remove(share).unwrap_or_default());
        assert!(u.hops > 0 || !u.held.is_empty(), "{share:?} has nothing");
        assert!(u.held.len() <= HELD_PER_SHARE && u.hops <= HOPS_PER_SHARE);
    }
    assert!(held.is_empty() && hops.is_empty());
    assert_eq!(n.held, n.shares.values().map(|u| u.held.len()).sum());
    for (due, ip) in &n.timers {
        assert_eq!(n.hops[ip].asks.due(), *due, "{ip:?}");
    }
    let answered: BTreeSet<_> = n.answered.iter().collect();
    assert_eq!(answered.len(), n.answered.len());
    assert!(n.held <= HELD_TOTAL && n.hops.len() <= HOPS_MAX);
    assert!(
        idle <= KNOWN_MAX,
        "{idle} known hops that nothing waits for"
    );
}

/// Nothing is asked for or waits any more.
fn is_idle(n: &Neighbours) -> bool {
    check(n);
    n.timers.is_empty() && n.held == 0
}

#[test]
fn a_packet_goes_to_its_next_hop() {
    let mut n = table();
    assert_eq!(n.route([10, 0, 9, 9], 0), Route::Hold([10, 0, 9, 9]));
    assert_eq!(n.route([8, 8, 8, 8], 0), Route::Hold([10, 0, 2, 2]));
    for all in [[255; 4], [10, 0, 255, 255]] {
        assert_eq!(n.route(all, 0), Route::Send(EVERYONE));
    }
    assert_eq!(n.route(NET.addr, 0), Route::Nowhere);
    let alone = Net {
        gateway: None,
        ..NET
    };
    n.set_net(Some(alone));
    assert_eq!(n.route([8, 8, 8, 8], 0), Route::Nowhere);
    // Two on a /31, and one on a /32, have no broadcast address.
    let pair = Net {
        prefix: 31,
        ..alone
    };
    assert!(!pair.is_broadcast([10, 0, 2, 15]) && pair.has([10, 0, 2, 14]));
    let single = Net {
        prefix: 32,
        ..alone
    };
    assert!(!single.has([10, 0, 2, 14]) && !single.is_broadcast(NET.addr));
    let all = Net { prefix: 0, ..alone };
    assert!(all.has([200, 1, 1, 1]));
    n.set_net(None);
    assert_eq!(n.route([10, 0, 9, 9], 0), Route::Nowhere);
}

/// Asked at 0, 1 and 2 s and given up at 3 s, with a slot free or not at the time of giving
/// up; the next packet starts again.
#[test]
fn three_asks_then_given_up() {
    for can_ask in [true, false] {
        let mut n = table();
        send(&mut n, A, hop(1), 0, 0);
        for t in 0..3 {
            assert_eq!(n.poll_at(true), Some(t * S));
            assert_eq!(n.next_ask(t * S, false), None, "no slot free");
            assert_eq!(asked(&mut n, t * S), [hop(1)]);
            assert!(asked(&mut n, (t + 1) * S - 1).is_empty());
        }
        assert_eq!(n.dropped().unanswered, 0);
        assert_eq!(n.poll_at(can_ask), Some(3 * S));
        assert_eq!(n.next_ask(3 * S, can_ask), None);
        assert_eq!(n.dropped().unanswered, 1);
        assert!(is_idle(&n) && n.hops.is_empty());
        send(&mut n, A, hop(1), 0, 3 * S);
        assert_eq!(asked(&mut n, 3 * S), [hop(1)]);
    }
}

/// An ask with no slot free stays due, and does not hide others that are to be given up.
#[test]
fn asks_wait_for_a_slot() {
    let mut n = table();
    send(&mut n, A, hop(2), 0, 0);
    for t in 0..3 {
        assert_eq!(asked(&mut n, t * S), [hop(2)]);
    }
    send(&mut n, A, hop(1), 1, 2 * S);
    assert_eq!(n.poll_at(false), Some(3 * S), "only the giving up");
    assert_eq!(n.next_ask(9 * S, false), None);
    assert_eq!(n.dropped().unanswered, 1);
    assert_eq!(n.poll_at(false), None);
    assert_eq!(asked(&mut n, 9 * S), [hop(1)]);
}

/// Only an answer to an ask changes the table; it lets what waited go, in order, and packets
/// sent before all of it left go behind it.
#[test]
fn only_what_was_asked_for_is_taken() {
    let mut n = table();
    assert!(!n.answer(hop(1), MAC, 0));
    assert!(n.hops.is_empty());
    for i in 0..3 {
        send(&mut n, A, hop(1), i, 0);
    }
    assert!(!n.answer(hop(1), MAC, 0), "not asked for yet");
    assert_eq!(asked(&mut n, 0), [hop(1)]);
    assert!(!n.answer(hop(2), MAC, 0));
    assert_eq!(n.hops.len(), 1);
    assert!(n.answer(hop(1), MAC, 0));
    assert!(!n.answer(hop(1), [2; 6], 1), "one ask, one answer");
    assert_eq!(n.next_answered().map(|f| tag(&f)), Some(0));
    assert!(!send(&mut n, A, hop(1), 3, 1), "behind the others");
    assert_eq!(released(&mut n), [1, 2, 3]);
    assert!(send(&mut n, A, hop(1), 4, 1));
    assert!(is_idle(&n));
}

/// A known hop is asked for again only when used after 30 s, and serves meanwhile; unanswered,
/// it serves to its 60 s after three asks, and then packets wait.
#[test]
fn known_hops_are_refreshed_in_use() {
    let mut n = table();
    send(&mut n, A, hop(1), 0, 0);
    asked(&mut n, 0);
    n.answer(hop(1), MAC, 0);
    released(&mut n);
    assert!(send(&mut n, A, hop(1), 0, REFRESH_NS - 1));
    assert_eq!(n.poll_at(true), None);
    assert!(send(&mut n, A, hop(1), 0, REFRESH_NS));
    assert_eq!(asked(&mut n, REFRESH_NS), [hop(1)]);
    assert!(n.answer(hop(1), MAC, REFRESH_NS));
    // Unanswered now.
    let from = 2 * REFRESH_NS;
    for t in 0..30 {
        assert!(send(&mut n, A, hop(1), 0, from + t * S), "{t}");
        let want: &[Ipv4] = if t < 3 { &[hop(1)] } else { &[] };
        assert_eq!(asked(&mut n, from + t * S), want, "{t}");
    }
    let end = REFRESH_NS + LIFETIME_NS;
    assert!(!send(&mut n, A, hop(1), 0, end));
    assert_eq!(asked(&mut n, end), [hop(1)]);
    // Idle past its life: nothing is asked for until it is used.
    n.answer(hop(1), MAC, end);
    released(&mut n);
    assert_eq!(n.poll_at(true), None);
    assert!(!send(&mut n, A, hop(1), 0, end + LIFETIME_NS));
}

#[test]
fn the_least_recently_used_hop_is_forgotten() {
    let mut n = table();
    for i in 0..KNOWN_MAX + 10 {
        let now = i as u64;
        send(&mut n, A, hop(i), 0, now);
        asked(&mut n, now);
        assert!(n.answer(hop(i), MAC, now));
        released(&mut n);
        assert!(send(&mut n, A, hop(0), 0, now), "used all the time");
    }
    assert_eq!(n.hops.len(), KNOWN_MAX);
    assert!(!n.hops.contains_key(&hop(10)));
    assert!(n.hops.contains_key(&hop(11)));
}

/// Each bound costs the program that reaches it its own oldest packets; the other's stay. The
/// share of `netd` and that of DHCP are bounded and safe alike.
#[test]
fn every_bound_costs_its_own_program() {
    for (a, b) in [(A, B), (Share::Netd, A), (A, Share::Dhcp)] {
        // One hop.
        let mut n = table();
        send(&mut n, b, hop(1), 1_000, 0);
        for i in 0..HELD_PER_HOP + 5 {
            send(&mut n, a, hop(1), i, 0);
        }
        assert_eq!(n.dropped().over, 5);
        asked(&mut n, 0);
        n.answer(hop(1), MAC, 0);
        let want: Vec<usize> = [1_000].into_iter().chain(5..HELD_PER_HOP + 5).collect();
        assert_eq!(released(&mut n), want);

        // All of a program's.
        let mut n = table();
        send(&mut n, b, hop(1), 1_000, 0);
        for i in 0..HELD_PER_SHARE + 5 {
            send(&mut n, a, hop(i % 4), i, 0);
        }
        assert_eq!(n.dropped().over, 5);
        assert_eq!(n.held, HELD_PER_SHARE + 1);
        assert_eq!(n.shares[&a].held.keys().next(), Some(&6), "the oldest went");

        // Hops not known.
        let mut n = table();
        for i in 0..HOPS_PER_SHARE + 5 {
            send(&mut n, a, hop(i), i, 0);
        }
        assert_eq!((n.hops.len(), n.dropped().over), (HOPS_PER_SHARE, 5));
        // A hop asked for already is open to it, and new ones to the other.
        send(&mut n, a, hop(3), 7, 0);
        send(&mut n, b, hop(1_000), 8, 0);
        assert_eq!((n.held, n.dropped().over), (HOPS_PER_SHARE + 2, 5));
    }
}

/// Hops whose packets were all dropped keep their times: nobody can have a hop asked for more
/// than once a second.
#[test]
fn dropped_packets_do_not_reset_the_asking() {
    let mut n = table();
    let mut asks = BTreeMap::<Ipv4, Vec<u64>>::new();
    for ms in 0..6_000u64 {
        let now = ms * 1_000_000;
        for i in 0..4 {
            send(&mut n, A, hop((ms as usize * 4 + i) % 40), 0, now);
        }
        for ip in asked(&mut n, now) {
            asks.entry(ip).or_default().push(now);
        }
    }
    assert_eq!(asks.len(), 40, "every hop had its turn");
    for (ip, at) in asks {
        assert!(at.windows(2).all(|w| w[1] - w[0] >= S), "{ip:?} {at:?}");
    }
}

/// With all the room taken, the program that holds most makes room; a small one's packet stays.
#[test]
fn the_total_is_paid_by_who_holds_most() {
    let mut n = table();
    send(&mut n, Share::App(0), hop(0), 5_000, 0);
    for app in 1..=HELD_TOTAL / HELD_PER_SHARE + 3 {
        for i in 0..HELD_PER_SHARE {
            send(&mut n, Share::App(app as u64), hop(app * 2 + i % 2), i, 0);
        }
    }
    assert_eq!(n.held, HELD_TOTAL);
    asked(&mut n, 0);
    n.answer(hop(0), MAC, 0);
    assert_eq!(released(&mut n), [5_000]);
}

/// The table never grows past its bound; a program that comes last still gets its hop, and what
/// others wait for stays.
#[test]
fn a_full_table_makes_room_for_another_program() {
    let mut n = table();
    let programs = HOPS_MAX / HOPS_PER_SHARE;
    for app in 0..programs {
        for i in 0..HOPS_PER_SHARE {
            send_unchecked(
                &mut n,
                Share::App(app as u64),
                hop(app * HOPS_PER_SHARE + i),
                0,
                0,
            );
        }
    }
    assert_eq!(n.hops.len(), HOPS_MAX);
    for i in 0..5 {
        send(&mut n, Share::App(9_999), hop(HOPS_MAX + i), i, 0);
    }
    assert_eq!(n.hops.len(), HOPS_MAX);
    asked(&mut n, 0);
    for i in 0..5 {
        assert!(n.answer(hop(HOPS_MAX + i), MAC, 0));
    }
    assert_eq!(released(&mut n), (0..5).collect::<Vec<_>>());
    for t in 1..=3 {
        asked(&mut n, t * S);
    }
    assert!(is_idle(&n));
}

/// A driver restart forgets the addresses, keeps what waits and starts the asking again.
#[test]
fn restart_asks_again() {
    let mut n = table();
    send(&mut n, A, hop(1), 0, 0);
    asked(&mut n, 0);
    n.answer(hop(1), MAC, 0);
    released(&mut n);
    send(&mut n, A, hop(2), 7, 0);
    send(&mut n, B, hop(3), 8, 0);
    for t in 0..3 {
        asked(&mut n, t * S);
    }
    // Answered, but its packet still waits for a slot.
    n.answer(hop(3), MAC, 2 * S);
    n.restart();
    assert!(!n.hops.contains_key(&hop(1)));
    assert_eq!(n.next_answered(), None);
    for t in 100..103 {
        assert_eq!(asked(&mut n, t * S), [hop(2), hop(3)]);
    }
    n.answer(hop(2), MAC, 102 * S);
    n.answer(hop(3), MAC, 102 * S);
    assert_eq!(released(&mut n), [7, 8]);
    assert!(is_idle(&n));
}

/// A change of the network routes what waits again, in order; the same network changes
/// nothing; and with another address, or none, it is dropped.
#[test]
fn a_new_network_routes_again() {
    let mut n = table();
    send(&mut n, A, [8, 8, 8, 8], 1, 0);
    send(&mut n, B, hop(1), 2, 0);
    send(&mut n, A, [8, 8, 4, 4], 3, 0);
    asked(&mut n, 0);
    n.set_net(Some(NET));
    assert!(asked(&mut n, 0).is_empty(), "asked for already");
    let gateway = Some([10, 0, 2, 3]);
    n.set_net(Some(Net { gateway, ..NET }));
    assert_eq!(asked(&mut n, 0), [[10, 0, 2, 3], hop(1)]);
    n.answer([10, 0, 2, 3], MAC, 0);
    assert_eq!(released(&mut n), [1, 3]);
    let addr = [10, 0, 2, 16];
    n.set_net(Some(Net { addr, ..NET }));
    assert_eq!(n.dropped().moved, 1);
    assert!(is_idle(&n) && n.hops.is_empty());
    n.set_net(Some(NET));
    send(&mut n, A, hop(1), 1, 0);
    n.set_net(None);
    assert_eq!(n.dropped().moved, 2);
}

/// A hop that answered keeps what waits for a transmit slot, however long none comes, through
/// the end of its address's life too.
#[test]
fn what_waits_for_a_slot_outlives_the_address() {
    for used_at in [
        None,
        Some(REFRESH_NS),
        Some(LIFETIME_NS - S / 2),
        Some(LIFETIME_NS + S),
    ] {
        let mut n = table();
        send(&mut n, A, hop(1), 0, 0);
        asked(&mut n, 0);
        n.answer(hop(1), MAC, 0);
        if let Some(at) = used_at {
            send(&mut n, A, hop(1), 1, at);
        }
        for t in 30..70 {
            assert_eq!(n.next_ask(t * S, false), None);
            check(&n);
        }
        // With a slot free asks go first, and what waits is sent in the same turn.
        asked(&mut n, 70 * S);
        let want: &[usize] = if used_at.is_some() { &[0, 1] } else { &[0] };
        assert_eq!(released(&mut n), want, "{used_at:?}");
        assert_eq!(n.dropped(), Dropped::default());
        assert!(!send(&mut n, A, hop(1), 2, 70 * S), "its life is over");
    }
}

/// Known hops with packets waiting for a slot do not count towards the bound, and push out none
/// that nothing waits for. Once their packets left they count.
#[test]
fn hops_past_the_bound_are_forgotten_later() {
    let mut n = table();
    let idle = hop(5_000);
    send(&mut n, B, idle, 0, 0);
    asked(&mut n, 0);
    n.answer(idle, MAC, 0);
    released(&mut n);
    for i in 0..KNOWN_MAX + 20 {
        let app = Share::App((i / 32) as u64);
        send(&mut n, app, hop(i), i, i as u64);
        asked(&mut n, i as u64);
        n.answer(hop(i), MAC, i as u64);
    }
    assert_eq!(n.hops.len(), KNOWN_MAX + 21);
    assert!(n.hops.contains_key(&idle));
    assert_eq!(released(&mut n).len(), KNOWN_MAX + 20);
    assert_eq!(n.hops.len(), KNOWN_MAX);
    assert!(!n.hops.contains_key(&idle));
    check(&n);
}

/// The same if the packets are dropped instead, for newer ones of the same programs.
#[test]
fn hops_whose_packets_were_dropped_are_forgotten() {
    let mut n = table();
    for i in 0..KNOWN_MAX + 20 {
        let app = Share::App((i / 32) as u64);
        send(&mut n, app, hop(i), i, i as u64);
        asked(&mut n, i as u64);
        n.answer(hop(i), MAC, i as u64);
    }
    for i in 0..9 * HELD_PER_SHARE {
        let to = hop(1_000 + i % 18);
        send(&mut n, Share::App(i as u64 % 9), to, i, 1_000);
    }
    let known = n.hops.values().filter(|h| h.known.is_some());
    assert_eq!(known.count(), KNOWN_MAX);
}

/// A hop whose packet waits for a slot is not the one forgotten, though it is the least recently
/// used: another program's scan costs that packet nothing.
#[test]
fn a_hop_with_a_packet_waiting_is_not_forgotten() {
    let mut n = table();
    for i in 0..=360 {
        let share = if i == 0 { B } else { A };
        send_unchecked(&mut n, share, hop(i), i, i as u64);
        asked(&mut n, i as u64);
        assert!(n.answer(hop(i), MAC, i as u64));
        assert!(n.hops.contains_key(&hop(0)), "forgotten at {i}");
    }
    check(&n);
    assert!(!n.hops.contains_key(&hop(1)), "idle ones were forgotten");
    // Only the scan's own packets past its bound were dropped.
    assert_eq!(n.dropped().over, 360 - HELD_PER_SHARE as u64);
    let left: Vec<usize> = (361 - HELD_PER_SHARE..=360).collect();
    assert_eq!(released(&mut n), [vec![0], left].concat());
}

/// A program that reaches thousands of machines within a second locks nobody out: the known hops
/// stay at their bound, and another's new hop is asked for at once and reached.
#[test]
fn a_scan_that_is_answered_locks_out_nobody() {
    let mut n = table();
    for i in 0..HOPS_MAX + 1_200 {
        let now = i as u64 * 100_000;
        send_unchecked(&mut n, A, hop(i), 0, now);
        asked(&mut n, now);
        n.answer(hop(i), MAC, now);
        released(&mut n);
        assert!(n.hops.len() <= KNOWN_MAX, "{} known", n.hops.len());
    }
    check(&n);
    let (now, to) = (S - 1, hop(9_000));
    send(&mut n, B, to, 1, now);
    assert_eq!(asked(&mut n, now), [to]);
    assert!(n.answer(to, MAC, now));
    assert_eq!(released(&mut n), [1]);
    assert_eq!(n.dropped(), Dropped::default());
}

/// One program pings the gateway, reaches 280 machines that answer, which pushes the gateway out
/// of the table, and pings it first again, over and over for a minute. What another sends to the
/// gateway goes out as soon as an answer comes, 1 ms after the ask, whoever asked.
#[test]
fn a_program_that_pushes_hops_out_delays_nobody() {
    const MS: u64 = S / 1_000;
    let gateway = NET.gateway.unwrap();
    for (send_every, pause) in [(503, 300), (1_501, 300), (503, 990)] {
        let mut n = table();
        let mut answers = Vec::new();
        // The scan starts when the ping has left, and the next ping follows it at once.
        let (mut scan_at, mut scanned) = (None, 0);
        let (mut asks, mut sent, mut waits) = (0, 0, Vec::new());
        send(&mut n, A, gateway, 0, 0);
        for ms in 1..60_000 {
            let now = ms * MS;
            for ip in std::mem::take(&mut answers) {
                assert!(n.answer(ip, MAC, now));
            }
            // The other's packets are numbered by when they were sent, the ping is 0.
            for t in released(&mut n) {
                match t {
                    0 => scan_at = Some(ms + pause),
                    SCAN => {}
                    t => waits.push(ms - t as u64),
                }
            }
            if scan_at.is_some_and(|at| ms == at + 10) {
                scan_at = send(&mut n, A, gateway, 0, now).then_some(ms + 1 + pause);
            } else if scan_at.is_some_and(|at| ms >= at) {
                for _ in 0..28 {
                    scanned += 1;
                    send_unchecked(&mut n, A, hop(scanned % 20_000), SCAN, now);
                }
            }
            if ms % send_every == 0 {
                sent += 1;
                if send(&mut n, B, gateway, ms as usize, now) {
                    waits.push(0);
                }
            }
            answers = asked(&mut n, now);
            asks += answers.iter().filter(|ip| **ip == gateway).count();
        }
        let late = waits.iter().filter(|&&w| w > 1).count();
        let all: u64 = waits.iter().sum();
        assert_eq!(
            late, 0,
            "of {sent} sent every {send_every} ms, {all} ms in all"
        );
        assert_eq!((waits.len(), n.dropped()), (sent, Dropped::default()));
        assert!(asks > 50, "pushed out {asks} times");
    }
}

/// What it takes to have a hop that answers asked for again within a second: 256 others that
/// answered or were sent to since it was last used.
#[test]
fn a_hop_is_pushed_out_by_256_others() {
    let mut n = table();
    let reach = |n: &mut Neighbours, i: usize| {
        let now = i as u64;
        if !send(n, A, hop(i % 1_000), 0, now) {
            assert_eq!(asked(n, now), [hop(i % 1_000)], "at once");
            assert!(n.answer(hop(i % 1_000), MAC, now));
            released(n);
        }
    };
    for i in 0..KNOWN_MAX {
        reach(&mut n, i);
    }
    assert!(n.hops.contains_key(&hop(0)), "255 others are not enough");
    reach(&mut n, KNOWN_MAX);
    assert!(!n.hops.contains_key(&hop(0)));
    assert!(n.hops.contains_key(&hop(1)));
    reach(&mut n, 1_000);
    assert!(n.hops.contains_key(&hop(0)));
}

/// Programs that wait for one another's hops cannot keep a full table to themselves.
#[test]
fn hops_shared_among_programs_do_not_lock_the_table() {
    let mut n = table();
    for i in 0..HOPS_MAX {
        let app = (i / HOPS_PER_SHARE) as u64;
        send_unchecked(&mut n, Share::App(app), hop(i), 0, 0);
    }
    // For each hop of the last one a packet of some other program waits too.
    for i in 0..HOPS_PER_SHARE {
        let to = hop(HOPS_MAX - HOPS_PER_SHARE + i);
        send_unchecked(&mut n, Share::App(i as u64), to, 0, 0);
    }
    check(&n);
    for i in 0..5 {
        let to = hop(HOPS_MAX + i);
        send(&mut n, Share::App(9_999), to, i, 0);
        assert!(n.hops.contains_key(&to), "{i}");
    }
    for i in HOPS_MAX - HOPS_PER_SHARE..HOPS_MAX {
        assert!(n.hops.contains_key(&hop(i)), "{i}: others wait for it");
    }
}

/// In a full table a program gets no more hops at the cost of those that ask for fewer, only a
/// known one that nothing waits for.
#[test]
fn a_full_table_is_shared_evenly() {
    const EACH: usize = 16;
    let mut n = table();
    send(&mut n, B, hop(0), 0, 0);
    asked(&mut n, 0);
    n.answer(hop(0), MAC, 0);
    released(&mut n);
    for i in 1..HOPS_MAX {
        let app = 100 + (i / EACH) as u64;
        send_unchecked(&mut n, Share::App(app), hop(i), 0, 0);
    }
    assert_eq!(n.hops.len(), HOPS_MAX);
    for i in 0..EACH + 2 {
        assert!(n.hops.contains_key(&hop(0)) || i > EACH, "{i}");
        send(&mut n, A, hop(HOPS_MAX + i), 0, 0);
        let got = n.hops.contains_key(&hop(HOPS_MAX + i));
        assert_eq!(got, i <= EACH, "{i}");
    }
}

/// With another driver the hops a program sends to are all asked for again, no more of them than
/// at any other time.
#[test]
fn a_restart_keeps_the_bounds() {
    let mut n = table();
    for i in 0..HELD_PER_SHARE {
        send(&mut n, A, hop(i), i, 0);
        asked(&mut n, 0);
        n.answer(hop(i), MAC, 0);
    }
    assert_eq!(n.held, HELD_PER_SHARE);
    n.restart();
    check(&n);
    assert_eq!(asked(&mut n, 0).len(), HOPS_PER_SHARE);
}

/// Anything in any order, with every bound reached: the table stays right, no hop is asked for
/// twice in a second unless it was forgotten to make room, every packet is sent or
/// counted, and a program that waits for nothing always gets its new hop.
#[test]
fn a_random_walk_keeps_the_table_right() {
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut rnd = |below: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) % below
    };
    let mut n = table();
    let (mut now, mut held, mut out) = (0, 0, 0);
    let mut last = BTreeMap::<Ipv4, u64>::new();
    let (mut most_hops, mut most_held) = (0, 0);
    for step in 1..2_000 {
        now += rnd(20) * 1_000_000 * if rnd(200) == 0 { 2_000 } else { 1 };
        // Few hops are used all the time, many now and then.
        let hops = if rnd(3) == 0 { 700 } else { 40 };
        let ip = hop(rnd(hops) as usize);
        let mut asks = Vec::new();
        match rnd(12) {
            // One program reaches 1,500 machines at once, or 130 send to 32 each.
            _ if step % 800 == 0 => {
                let scan = step == 800;
                let from = 1_000 + rnd(20_000) as usize;
                for i in 0..if scan { 1_500 } else { 130 * HOPS_PER_SHARE } {
                    let app = if scan { 50 } else { 100 + i / HOPS_PER_SHARE };
                    let (share, ip) = (Share::App(app as u64), hop(from + i));
                    held += u64::from(!send_unchecked(&mut n, share, ip, 0, now));
                    if scan {
                        asks.extend(asked(&mut n, now));
                        n.answer(ip, MAC, now);
                        out += u64::from(n.next_answered().is_some());
                    }
                }
                check(&n);
                let to = hop(30_000 + step);
                held += u64::from(!send_unchecked(&mut n, Share::App(9_999), to, 0, now));
                assert!(n.hops.contains_key(&to), "locked out");
            }
            0..=5 => {
                let share = match rnd(12) {
                    0 => Share::Netd,
                    1 => Share::Dhcp,
                    2..=6 => Share::App(1),
                    app => Share::App(app),
                };
                for _ in 0..=rnd(12) {
                    held += u64::from(!send_unchecked(&mut n, share, ip, 0, now));
                }
            }
            6..=7 => {
                let slots = rnd(8);
                for i in 0..=slots {
                    asks.extend(n.next_ask(now, i < slots));
                }
            }
            8..=9 => {
                let known = n.timers.iter().nth(rnd(30) as usize).map(|t| t.1);
                n.answer(known.unwrap_or(ip), MAC, now);
            }
            10 => out += (0..rnd(10)).filter_map(|_| n.next_answered()).count() as u64,
            _ if rnd(300) > 0 => {}
            _ => {
                // The asking starts over (module docs).
                last.clear();
                let gateway = Some([10, 0, 2, 2 + rnd(2) as u8]);
                match rnd(3) {
                    0 => n.restart(),
                    1 => n.set_net(Some(Net { gateway, ..NET })),
                    _ => {
                        n.set_net(None);
                        n.set_net(Some(NET));
                    }
                }
            }
        }
        // A full table takes long to check.
        if n.hops.len() < 1_000 || step % 20 == 0 {
            check(&n);
        }
        for ip in asks {
            let again = last.insert(ip, now).is_some_and(|t| now - t < S);
            assert!(!again, "{ip:?}");
        }
        // A hop asked for less than a second ago is gone only if there was no room for it.
        let idle = n.hops.values().filter(|h| h.idle().is_some()).count();
        let full = idle == KNOWN_MAX || n.hops.len() == HOPS_MAX;
        last.retain(|ip, t| {
            let there = n.hops.contains_key(ip);
            assert!(there || full || now - *t >= S, "{ip:?} forgotten");
            there
        });
        most_hops = most_hops.max(n.hops.len());
        most_held = most_held.max(n.held);
    }
    assert_eq!((most_hops, most_held), (HOPS_MAX, HELD_TOTAL));
    let Dropped {
        unanswered,
        over,
        moved,
    } = n.dropped();
    assert_eq!(held, out + unanswered + over + moved + n.held as u64);
    assert!(
        out > 500 && unanswered > 100 && over > 50,
        "{out} {unanswered} {over}"
    );
}
