extern crate std;

use std::vec::Vec;

use super::*;

const PIT_HZ: u64 = 1_193_182;
/// Nanoseconds that one access to a port takes.
const ACCESS: u64 = 1_000;
const MS: u64 = 1_000_000;

/// Something that holds the processor up: in a round, before one of its accesses, for so long.
#[derive(Clone, Copy, Debug)]
struct Stall {
    round: usize,
    access: u64,
    ns: u64,
}

/// What is wrong with the machine as a whole.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// Nothing answers: every read gives ones, so the count seems to be over.
    Missing,
    /// It answers, but does not count.
    Still,
    /// It counts, but the bit that says that the count is over never rises: after 55 ms the count
    /// begins again, and nobody notices.
    NoEnd,
    /// The counter of the processor is this much ahead from this round and access on.
    TscJump(usize, u64, i64),
}

/// A PIT and a TSC on one time. Both run on while the processor is held up, as on a machine.
struct Machine {
    hz: u64,
    now: u64,
    round: usize,
    access: u64,
    started: u64,
    stalls: Vec<Stall>,
    /// Holds up every access by up to this long, by chance.
    noise: u64,
    seed: u64,
    fault: Fault,
}

impl Machine {
    fn new(hz: u64) -> Self {
        Machine {
            hz,
            now: 7 * MS,
            round: 0,
            access: 0,
            started: 0,
            stalls: Vec::new(),
            noise: 0,
            seed: 0x9e37_79b9_7f4a_7c15,
            fault: Fault::None,
        }
    }

    fn stalled(hz: u64, stalls: &[Stall]) -> Self {
        Machine {
            stalls: stalls.to_vec(),
            ..Self::new(hz)
        }
    }

    fn random(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    /// One access: what holds it up comes first.
    fn access(&mut self) {
        let (round, access) = (self.round, self.access);
        self.now += self
            .stalls
            .iter()
            .filter(|s| s.round == round && s.access == access)
            .map(|s| s.ns)
            .sum::<u64>();
        if self.noise > 0 {
            self.now += self.random() % self.noise;
        }
        self.now += ACCESS;
        self.access += 1;
    }

    fn tsc(&self) -> u64 {
        let ticks = (u128::from(self.now) * u128::from(self.hz) / 1_000_000_000) as u64;
        match self.fault {
            Fault::TscJump(round, access, by) if (self.round, self.access) >= (round, access) => {
                ticks.wrapping_add_signed(by)
            }
            _ => ticks,
        }
    }
}

impl Counter for Machine {
    fn tells_its_end(&mut self) -> bool {
        self.fault != Fault::NoEnd
    }

    fn restart(&mut self) {
        self.round += 1;
        self.access = 0;
        for _ in 0..6 {
            self.access();
        }
        self.started = self.now;
    }

    fn sample(&mut self) -> Option<Sample> {
        let before = self.tsc();
        self.access();
        // Latched as the access begins or as it ends: nobody can tell.
        let latched = self.now - ACCESS * (self.random() & 1);
        let count = (latched - self.started) * PIT_HZ / 1_000_000_000;
        let after = self.tsc();
        for _ in 0..3 {
            self.access();
        }
        let over = (self.now - self.started) * PIT_HZ / 1_000_000_000 >= 0xFFFF;
        match self.fault {
            Fault::Missing => None,
            Fault::Still => Some(Sample {
                before,
                after,
                count: 0,
            }),
            Fault::NoEnd => Some(Sample {
                before,
                after,
                count: count % 0x1_0000,
            }),
            _ if over => None,
            _ => Some(Sample {
                before,
                after,
                count,
            }),
        }
    }

    fn enough(&self, _tsc: u64, count: u64) -> bool {
        count >= PIT_HZ / 200
    }
}

/// How far `hz` is from the truth, in thousandths of it.
fn off(hz: u64, truth: u64) -> u64 {
    hz.abs_diff(truth) * 1000 / truth
}

/// The accesses of a round that nothing disturbs, about.
const ACCESSES: u64 = 5_000;

#[test]
fn a_quiet_machine_agrees_at_once() {
    for hz in [100_000_000, 999_999_999, 2_400_000_000, 6_000_000_000] {
        let mut machine = Machine::new(hz);
        let begin = machine.now;
        let Measured::Agreed(rate) = measure(&mut machine) else {
            panic!("{hz}: no rounds agree");
        };
        assert!(off(rate.tsc_hz(PIT_HZ), hz) <= 2, "{hz}: {rate:?}");
        assert_eq!(machine.round, AGREE);
        assert!(machine.now - begin < 16 * MS, "three rounds of 5 ms");
    }
}

/// One stall, at any place of any of the first rounds, changes nothing.
#[test]
fn one_stall_does_not_change_the_rate() {
    let hz = 1_000_000_000;
    for ns in [MS, 10 * MS, 40 * MS, 76 * MS, 2_000 * MS] {
        for round in 1..=AGREE {
            // Each of the first accesses, where a round begins, then every 37th.
            for access in (0..40).chain((40..ACCESSES).step_by(37)) {
                let stall = Stall { round, access, ns };
                let mut machine = Machine::stalled(hz, &[stall]);
                let Measured::Agreed(rate) = measure(&mut machine) else {
                    panic!("{stall:?}: no rounds agree");
                };
                let got = rate.tsc_hz(PIT_HZ);
                assert!(off(got, hz) <= 5, "{stall:?}: {got}");
            }
        }
    }
}

/// A stall in every round, each at a place of its own: whatever agrees is right, and what does not
/// agree is told as unsure and is close.
#[test]
fn a_stall_in_every_round_is_seen_through() {
    let hz = 2_000_000_000;
    let mut places = Machine::new(hz);
    let mut agreed = 0;
    for ns in [MS, 76 * MS] {
        for _ in 0..300 {
            let stalls: Vec<_> = (1..=ROUNDS)
                .map(|round| Stall {
                    round,
                    access: 200 + places.random() % ACCESSES,
                    ns,
                })
                .collect();
            let mut machine = Machine::stalled(hz, &stalls);
            match measure(&mut machine) {
                Measured::Agreed(rate) => {
                    agreed += 1;
                    assert!(off(rate.tsc_hz(PIT_HZ), hz) <= 5, "{stalls:?}: {rate:?}");
                }
                Measured::Unsure(rate) => {
                    assert!(off(rate.tsc_hz(PIT_HZ), hz) <= 20, "{stalls:?}: {rate:?}");
                }
                Measured::Nothing => panic!("{stalls:?}: nothing measured"),
            }
        }
    }
    assert!(agreed > 550, "only {agreed} of 600 agree");
}

/// A shorter stall in the first reading of every round does no harm: a round begins with several.
#[test]
fn a_stall_where_every_round_begins_does_no_harm() {
    let hz = 1_000_000_000;
    let stalls: Vec<_> = (1..=ROUNDS)
        .map(|round| Stall {
            round,
            access: 6,
            ns: MS,
        })
        .collect();
    let mut machine = Machine::stalled(hz, &stalls);
    let Measured::Agreed(rate) = measure(&mut machine) else {
        panic!("no rounds agree");
    };
    assert!(off(rate.tsc_hz(PIT_HZ), hz) <= 5);
    assert_eq!(machine.round, AGREE);
}

/// Whatever holds the processor up, and wherever: the true rate lies between the two ends.
#[test]
fn the_range_of_two_samples_holds_the_true_rate() {
    for (hz, noise) in [
        (1_000_000_000, 2),
        (2_399_999_999, 700),
        (5_000_000_000, 90_000),
    ] {
        let truth = Rate::between_ticks(hz, PIT_HZ).unwrap();
        let mut machine = Machine::new(hz);
        machine.noise = noise;
        let mut first = None;
        let (mut below, mut above) = (0, 0);
        for i in 0..20_000 {
            if i % 50 == 0 {
                machine.restart();
                first = machine.sample();
                continue;
            }
            let (Some(first), Some(last)) = (first, machine.sample()) else {
                continue;
            };
            let Some(rate) = Rate::between(&first, &last) else {
                continue;
            };
            assert!(rate.low <= truth + 1 && truth <= rate.high + 1, "{rate:?}");
            below += usize::from(rate.middle() < truth);
            above += usize::from(rate.middle() > truth);
        }
        assert!(below > 100 && above > 100, "{below} {above}");
    }
}

/// A counter that gives these samples, round by round (the last ones again and again). In each round
/// it runs out after them.
struct Script {
    rounds: Vec<Vec<Sample>>,
    round: usize,
    next: usize,
    taken: usize,
}

impl Script {
    /// Readings at these microseconds, each so many long, of a TSC and a counter of 1 GHz. Neither
    /// begins at 0.
    fn new(readings: &[(u64, u64)]) -> Self {
        let samples = readings.iter().map(|&(at, long)| Sample {
            before: 7_000_000_000 + at * 1000,
            after: 7_000_000_000 + (at + long) * 1000,
            count: 4_000_000 + (at + long) * 1000,
        });
        Script::rounds([samples.collect()].into())
    }

    /// Rounds that say with certainty that the TSC runs at so many GHz.
    fn of_ghz(rates: &[u64]) -> Self {
        let round = |ghz: &u64| {
            let samples = [0, 2, 4, 6, 6_000].map(|at| Sample {
                before: at * 1000 * ghz,
                after: at * 1000 * ghz + 1,
                count: at * 1000,
            });
            samples.to_vec()
        };
        Script::rounds(rates.iter().map(round).collect())
    }

    fn rounds(rounds: Vec<Vec<Sample>>) -> Self {
        Script {
            rounds,
            round: 0,
            next: 0,
            taken: 0,
        }
    }
}

impl Counter for Script {
    fn restart(&mut self) {
        self.round += 1;
        self.next = 0;
    }
    fn sample(&mut self) -> Option<Sample> {
        self.next += 1;
        self.taken += 1;
        let round = self.round.clamp(1, self.rounds.len()) - 1;
        self.rounds[round].get(self.next - 1).copied()
    }
    fn enough(&self, tsc: u64, count: u64) -> bool {
        if self.rounds.len() == 1 {
            // Both from the start of the round, so they differ by the length of a reading at most.
            assert!(tsc.abs_diff(count) < 1_000_000, "{tsc} {count}");
        }
        count >= 5_000_000
    }
}

/// Eight rounds, three that agree, half a percent: X12 in docs/invariants.md promises them.
#[test]
fn three_rounds_must_agree() {
    assert_eq!((ROUNDS, AGREE, NARROW), (8, 3, 200));
    let ghz = |rate: Rate| (rate.tsc_hz(1_000_000_000) + 50_000_000) / 100_000_000;
    for (rates, right, rounds) in [
        (&[2, 2, 2][..], 20, 3),
        // Two that agree on something wrong do not win.
        (&[9, 9, 2, 2, 2], 20, 5),
        (&[9, 2, 8, 2, 7, 6, 5, 2], 20, 8),
    ] {
        let mut script = Script::of_ghz(rates);
        let Measured::Agreed(rate) = measure(&mut script) else {
            panic!("{rates:?} do not agree");
        };
        assert_eq!((ghz(rate), script.round), (right, rounds), "{rates:?}");
    }
    // Never three: the rate of the most rounds, wherever they are.
    for rates in [[9, 8, 7, 6, 5, 4, 2, 2], [9, 2, 8, 7, 2, 6, 5, 4]] {
        let mut script = Script::of_ghz(&rates);
        let Measured::Unsure(rate) = measure(&mut script) else {
            panic!("{rates:?} agree");
        };
        assert_eq!((ghz(rate), script.round), (20, 8), "{rates:?}");
    }
}

/// The timer of a local APIC on a slow crystal: many readings show the same count, as they are much
/// faster than it. No hold-up makes the tick wrong.
#[test]
fn a_stall_does_not_change_the_tick() {
    /// Nanoseconds that one reading takes.
    const READ: u64 = 50;
    const TSC_HZ: u64 = 3_000_000_000;
    struct Timer {
        hz: u64,
        now: u64,
        started: u64,
        round: usize,
        reading: usize,
        /// In this round (0: each), at this reading, within it or before it, for so long.
        stall: (usize, usize, bool, u64),
    }
    impl Timer {
        fn hold(&mut self, within: bool) {
            let (round, reading, place, ns) = self.stall;
            if (round == 0 || round == self.round) && (reading, place) == (self.reading, within) {
                self.now += ns;
            }
        }
    }
    impl Counter for Timer {
        fn restart(&mut self) {
            (self.round, self.reading) = (self.round + 1, 0);
            self.now += READ;
            self.started = self.now;
        }
        fn sample(&mut self) -> Option<Sample> {
            self.reading += 1;
            self.hold(false);
            let before = self.now * (TSC_HZ / 1_000_000_000);
            self.now += READ / 2;
            let count = (self.now - self.started) * self.hz / 1_000_000_000;
            self.hold(true);
            self.now += READ / 2;
            Some(Sample {
                before,
                after: self.now * (TSC_HZ / 1_000_000_000),
                count,
            })
        }
        fn enough(&self, tsc: u64, _count: u64) -> bool {
            tsc >= TSC_HZ / 200
        }
    }
    // Crystals of 19.2 and 24 MHz, a bus of 100 MHz and the 1 GHz of QEMU, all divided by 16.
    for hz in [1_200_000, 1_500_000, 6_250_000, 62_500_000] {
        for ns in [0, 1_000, MS, 5 * MS, 10 * MS, 76 * MS] {
            for round in 0..=AGREE {
                for reading in [1, 2, 4, 5, 6, 100, 3_000, 16_000] {
                    for within in [false, true] {
                        let mut timer = Timer {
                            hz,
                            now: 0,
                            started: 0,
                            round: 0,
                            reading: 0,
                            stall: (round, reading, within, ns),
                        };
                        let Measured::Agreed(rate) = measure(&mut timer) else {
                            panic!("{:?} at {hz} Hz: no rounds agree", timer.stall);
                        };
                        let count = rate.counter_ticks(TSC_HZ / 250);
                        let due = hz / 250;
                        assert!(
                            count.abs_diff(due) * 200 <= due,
                            "{:?} at {hz} Hz: {count}, not {due}",
                            timer.stall
                        );
                    }
                }
            }
        }
    }
}

const BEGIN: [(u64, u64); 4] = [(0, 1), (2, 1), (4, 1), (6, 1)];

#[test]
fn a_round_keeps_its_tightest_range_and_waits_for_one() {
    // A good reading, then one that was held up, then the counter runs out.
    let readings = [&BEGIN[..], &[(4_000, 1), (4_100, 900)]].concat();
    let rate = round(&mut Script::new(&readings)).unwrap();
    assert!(rate.is_narrow(), "{rate:?}");
    // Long enough at 6 ms, but that reading was held up: the round goes on to the next.
    let readings = [&BEGIN[..], &[(6_000, 900), (7_000, 1), (8_000, 1)]].concat();
    let mut script = Script::new(&readings);
    assert!(round(&mut script).unwrap().is_narrow());
    assert_eq!(script.taken, 6);
    // Narrow from 1 ms on, but a round is not over before 5 ms.
    let readings = [
        &BEGIN[..],
        &[(1_000, 1), (3_000, 1), (4_900, 1), (5_100, 1), (6_000, 1)],
    ]
    .concat();
    let mut script = Script::new(&readings);
    assert!(round(&mut script).unwrap().is_narrow());
    assert_eq!(script.taken, 8);
}

#[test]
fn a_tsc_that_goes_back_gives_no_range() {
    let sample = |before, after, count| Sample {
        before,
        after,
        count,
    };
    let (first, last) = (sample(1000, 1010, 100), sample(2000, 2010, 1100));
    assert!(Rate::between(&first, &last).is_some());
    let back = |s: Sample| sample(s.after, s.before, s.count);
    assert_eq!(Rate::between(&back(first), &last), None);
    assert_eq!(Rate::between(&first, &back(last)), None);
    assert_eq!(Rate::between(&last, &first), None);
    let long_ago = sample(0, 5, 1100);
    assert_eq!(Rate::between(&first, &long_ago), None);
}

/// It counts, but every reading is held up so long that no range gets narrow, and it never runs out.
#[test]
fn a_counter_that_never_gets_better_ends_too() {
    struct Endless(u64);
    impl Counter for Endless {
        fn restart(&mut self) {}
        fn sample(&mut self) -> Option<Sample> {
            self.0 += 1;
            Some(Sample {
                before: 0,
                after: self.0 * 1000,
                count: self.0,
            })
        }
        fn enough(&self, _tsc: u64, _count: u64) -> bool {
            true
        }
    }
    let mut counter = Endless(0);
    assert!(!matches!(measure(&mut counter), Measured::Agreed(_)));
    assert!(counter.0 < 150_000, "{}", counter.0);
}

/// Every access is held up: it ends, soon, and the true rate is where it says.
#[test]
fn constant_noise_ends_with_an_honest_range() {
    let hz = 1_000_000_000;
    for noise in [20_000, 200_000, MS, 100 * MS] {
        for seed in 1..200 {
            let mut machine = Machine::new(hz);
            (machine.noise, machine.seed) = (noise, seed);
            match measure(&mut machine) {
                Measured::Agreed(rate) => assert!(off(rate.tsc_hz(PIT_HZ), hz) <= 5),
                Measured::Unsure(rate) => {
                    assert!(rate.low <= rate.high);
                    let truth = Rate::between_ticks(hz, PIT_HZ).unwrap();
                    assert!(rate.low <= truth, "{noise} {seed} {rate:?}");
                    assert!(rate.high >= truth, "{noise} {seed} {rate:?}");
                }
                Measured::Nothing => assert!(noise > MS, "{noise} {seed}"),
            }
            assert!(machine.round <= ROUNDS);
        }
    }
}

#[test]
fn a_counter_that_is_missing_or_still_ends_the_wait() {
    for fault in [Fault::Missing, Fault::Still] {
        let mut machine = Machine::new(3_000_000_000);
        machine.fault = fault;
        let begin = machine.now;
        assert_eq!(measure(&mut machine), Measured::Nothing);
        assert!(machine.now - begin < 50 * MS);
    }
}

/// A core that is away for 76 of every 80 ms, and a count that begins again meanwhile: all rounds
/// agree, on a clock more than three times too fast. So such a counter is not used at all.
#[test]
fn a_counter_that_hides_its_end_is_not_believed() {
    let hz = 1_000_000_000;
    let stalls: Vec<_> = (1..=ROUNDS)
        .map(|round| Stall {
            round,
            access: 100,
            ns: 76 * MS,
        })
        .collect();
    let mut machine = Machine::stalled(hz, &stalls);
    machine.fault = Fault::NoEnd;
    assert_eq!(measure(&mut machine), Measured::Nothing);
    // One that tells it is held up as long, and gives the right rate.
    let mut machine = Machine::stalled(hz, &stalls);
    let measured = measure(&mut machine);
    let (Measured::Agreed(rate) | Measured::Unsure(rate)) = measured else {
        panic!("nothing measured");
    };
    assert!(off(rate.tsc_hz(PIT_HZ), hz) <= 10);
}

/// The processor's counter jumps, forward or back, as if the core had been moved.
#[test]
fn a_jump_of_the_tsc_spoils_one_round_only() {
    let hz = 1_000_000_000;
    for by in [-400_000_000, -3_000, 3_000, 60_000, 400_000_000] {
        for round in 1..=AGREE {
            for access in (0..ACCESSES).step_by(211) {
                let mut machine = Machine::new(hz);
                machine.fault = Fault::TscJump(round, access, by);
                let Measured::Agreed(rate) = measure(&mut machine) else {
                    panic!("jump of {by} in round {round} at {access}: no rounds agree");
                };
                let got = rate.tsc_hz(PIT_HZ);
                assert!(off(got, hz) <= 5, "{by} {round} {access}: {got}");
            }
        }
    }
}

/// The verdict on a set of rounds does not depend on their order.
#[test]
fn the_order_of_the_rounds_does_not_matter() {
    let near = |low: u64| Rate {
        low,
        high: low + low / 400,
    };
    // Three that agree, one that is far too high, one that spans all, and two that agree on
    // something else.
    let mut rounds = [
        near(1_000_000),
        near(1_000_700),
        near(1_001_000),
        near(8_631_000),
        Rate {
            low: 100_000,
            high: 9_000_000,
        },
        near(3_000_000),
        near(3_000_100),
    ];
    let expected = overlap(rounds.iter()).unwrap();
    // Four hold with the one that spans all.
    assert_eq!(expected.0, 4);
    assert!(expected.1.low >= 1_000_000 && expected.1.high < 1_004_000);
    let mut machine = Machine::new(1);
    for _ in 0..2_000 {
        for i in (1..rounds.len()).rev() {
            rounds.swap(i, machine.random() as usize % (i + 1));
        }
        assert_eq!(overlap(rounds.iter()).unwrap(), expected, "{rounds:?}");
    }
}

/// Two rates with as many rounds each: which one counts does not depend on the order either.
#[test]
fn a_draw_goes_to_the_narrower_rate() {
    let narrow = Rate {
        low: 3_000_000,
        high: 3_000_100,
    };
    let wide = Rate {
        low: 1_000_000,
        high: 1_004_000,
    };
    assert_eq!(overlap([narrow, wide].iter()), Some((1, narrow)));
    assert_eq!(overlap([wide, narrow].iter()), Some((1, narrow)));
}

/// Three rounds that say something else do not outvote each other into an answer.
#[test]
fn rounds_that_differ_do_not_agree() {
    let wide = Rate {
        low: 500_000,
        high: 5_000_000,
    };
    assert!(!wide.is_narrow());
    let far = [1_000_000, 1_100_000, 1_200_000].map(|low| Rate {
        low,
        high: low + 1_000,
    });
    assert_eq!(overlap(far.iter()).unwrap().0, 1);
    assert_eq!(agreed(&far), None);
    // Wide ranges agree with the wrong one as they do with a right one.
    let wrong = Rate {
        low: 4_000_000,
        high: 4_001_000,
    };
    assert!(wrong.is_narrow());
    assert_eq!(agreed(&[wrong, wide, wide, wide]), None);
    assert_eq!(agreed(&[wrong, wide, wrong, wrong]), Some(wrong));
}

#[test]
fn the_tick_comes_from_the_rate() {
    // 16 TSC ticks for each tick of the timer: 1 GHz against 62.5 MHz.
    let rate = Rate {
        low: 16 << FRACTION,
        high: 16 << FRACTION,
    };
    assert_eq!(rate.counter_ticks(4_000_000), 250_000);
    assert_eq!(rate.tsc_hz(62_500_000), 1_000_000_000);
}

#[test]
fn the_bootloader_is_believed_unless_the_rounds_agree_on_something_else() {
    const GHZ: u64 = 1_000_000_000;
    let at = |hz: u64| {
        let ticks = Rate::between_ticks(hz, PIT_HZ).unwrap();
        Rate {
            low: ticks,
            high: ticks,
        }
    };
    let agreed = Measured::Agreed(at(GHZ));
    let near = |got: (u64, Basis), hz, basis| {
        assert!(off(got.0, hz) == 0, "{got:?}");
        assert_eq!(got.1, basis);
    };
    near(choose(None, agreed, PIT_HZ), GHZ, Basis::Measured);
    // Half a percent away at most, it counts: it may come from the processor itself.
    for told in [GHZ + GHZ / 201, GHZ - GHZ / 201] {
        assert_eq!(
            choose(Some(told), agreed, PIT_HZ),
            (told, Basis::Bootloader)
        );
    }
    // Farther away it does not, as after a short disturbance of the bootloader's own measurement.
    for told in [
        1,
        40_000_000,
        GHZ - GHZ / 199,
        GHZ + GHZ / 199,
        8 * GHZ,
        u64::MAX,
    ] {
        near(
            choose(Some(told), agreed, PIT_HZ),
            GHZ,
            Basis::Overruled { told },
        );
    }
    near(choose(Some(0), agreed, PIT_HZ), GHZ, Basis::Measured);
}

/// A range from `low` to `high` Hz.
fn range(low: u64, high: u64) -> Rate {
    Rate {
        low: Rate::between_ticks(low, PIT_HZ).unwrap(),
        high: Rate::between_ticks(high, PIT_HZ).unwrap(),
    }
}

/// Nothing vouches for the bootloader then, so its rate must at least be one that the rounds allow.
#[test]
fn rounds_that_do_not_agree_still_limit_the_bootloader() {
    const GHZ: u64 = 1_000_000_000;
    let weak = Measured::Unsure(range(2 * GHZ, 4 * GHZ));
    for told in [2 * GHZ + 1000, 3 * GHZ, 4 * GHZ - 1000] {
        assert_eq!(
            choose(Some(told), weak, PIT_HZ),
            (told, Basis::BootloaderAlone)
        );
    }
    for told in [1, GHZ, 2 * GHZ - 1000, 4 * GHZ + 1000, 8 * GHZ, u64::MAX] {
        let (hz, basis) = choose(Some(told), weak, PIT_HZ);
        assert_eq!(basis, Basis::Unsure { told: Some(told) });
        assert!(off(hz, 3 * GHZ) == 0, "{hz}");
    }
    let (hz, basis) = choose(None, weak, PIT_HZ);
    assert_eq!(basis, Basis::Unsure { told: None });
    assert!(off(hz, 3 * GHZ) == 0, "{hz}");
}

/// Three rounds that agree are believed, whatever they say. What nothing vouches for must at least
/// be a rate that a processor can have.
#[test]
fn only_what_nobody_vouches_for_must_be_likely() {
    const GHZ: u64 = 1_000_000_000;
    for odd in [1_000_000, 40_000_000, 30 * GHZ] {
        let agreed = Measured::Agreed(range(odd, odd));
        let (hz, basis) = choose(None, agreed, PIT_HZ);
        assert_eq!(basis, Basis::Measured);
        assert!(off(hz, odd) == 0, "{hz}");
        let (hz, basis) = choose(Some(GHZ), agreed, PIT_HZ);
        assert_eq!(basis, Basis::Overruled { told: GHZ });
        assert!(off(hz, odd) == 0, "{hz}");

        let weak = Measured::Unsure(range(odd, odd));
        assert_eq!(choose(None, weak, PIT_HZ), (GUESS_HZ, Basis::Guess));
        assert_eq!(
            choose(Some(GHZ), weak, PIT_HZ),
            (GHZ, Basis::BootloaderAlone)
        );
    }
    for odd in [0, 1, 40_000_000, 30 * GHZ, u64::MAX] {
        assert_eq!(
            choose(Some(odd), Measured::Nothing, PIT_HZ),
            (GUESS_HZ, Basis::Guess)
        );
    }
    assert_eq!(
        choose(Some(GHZ), Measured::Nothing, PIT_HZ),
        (GHZ, Basis::BootloaderAlone)
    );
    // With less than one count for each tick the timer would not run.
    let agreed = Measured::Agreed(range(100, 100));
    assert_eq!(choose(None, agreed, PIT_HZ), (GUESS_HZ, Basis::Guess));
}
