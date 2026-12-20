//! Every record the engine can reach is one the `INTEGRITY` reply
//! accepts, and a refused observation leaves the record unchanged.
use super::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        // xorshift64*: deterministic and dependency free.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % n
    }
}

#[test]
fn random_observations_always_satisfy_the_wire_rules() {
    let file = FileRange {
        length: 5 * PAGE + 9,
        ..FILE
    };
    for seed in 1..=300u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut row = IntegrityRecord::new(file).unwrap();
        let mut clock = NOW;
        for _ in 0..60 {
            let unit = rng.next(6);
            let at = FileRange {
                offset: unit * PAGE,
                ..file
            };
            let ptr = BlockPtr {
                addr: 128 + unit + 16 * rng.next(2),
                ..PTR
            };
            let replica = rng.next(2) as u8;
            // Valid, unknown, regressed and pre-2000 wall times.
            let utc = match rng.next(4) {
                0 => 0,
                1 => clock - 1,
                2 => FIRST - 1,
                _ => {
                    clock += 1;
                    clock
                }
            };
            let before = row.clone();
            let result = match rng.next(8) {
                0 | 1 => {
                    let start = rng.next(file.length);
                    let len = rng.next(file.length - start) + 1;
                    row.read(
                        FileRange {
                            offset: start,
                            ..file
                        },
                        len,
                        utc,
                    )
                }
                2 => row.fault(at, ptr, replica, rng.next(2) == 0),
                3 => row.repaired(at, ptr, replica, utc),
                4 => row.confirmed(at, ptr, replica, utc),
                5 => row.failed(at, ptr, replica),
                6 if rng.next(8) == 0 => row.lose_coverage(),
                6 => row.fault(at, ptr, replica, false),
                _ if rng.next(8) == 0 => row.mark_known_good(file, utc),
                _ => row.read(at, 1, utc),
            };
            if result.is_err() {
                assert_eq!(row, before, "seed {seed}");
            }
            assert!(row.valid(), "seed {seed}: {row:?}");
            if row.state() == State::Verified || row.state() == State::RepairedAndVerified {
                assert_ne!(row.verified(), Verified::Absent, "seed {seed}");
            }
        }
    }
}
