//! Ephemeral ports (phase 11 spec §5.3): 49152–65535, each drawn at random (RFC 6056's simple
//! random selection; milestone 3 plan, decision 3), probing upward past ports in use. NET9
//! asks for a source port that cannot be guessed from the last one, so the next port is never
//! the previous one plus one by design. `random_get` seeds the generator once.

/// The first ephemeral port.
pub const EPHEMERAL_FIRST: u16 = 49152;
/// The last ephemeral port.
pub const EPHEMERAL_LAST: u16 = 65535;

/// How many ephemeral ports there are.
const COUNT: u32 = (EPHEMERAL_LAST - EPHEMERAL_FIRST) as u32 + 1;

/// Stands in for a zero seed, which xorshift would never leave.
const ZERO_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// Draws ephemeral ports.
#[derive(Debug)]
pub struct Ephemeral {
    /// The xorshift64* state; never 0.
    state: u64,
}

impl Ephemeral {
    /// A generator seeded with `seed` (from `random_get`).
    pub fn new(seed: u64) -> Ephemeral {
        Ephemeral {
            state: if seed == 0 { ZERO_SEED } else { seed },
        }
    }

    /// The next value of the xorshift64* generator.
    fn random(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A port drawn at random for which `in_use` is false: from the drawn port upward,
    /// wrapping after the last, past ports in use; `None` only if every port is in use.
    pub fn next(&mut self, in_use: impl Fn(u16) -> bool) -> Option<u16> {
        // The high bits are the best mixed; below COUNT: fits.
        let start = ((self.random() >> 32) % u64::from(COUNT)) as u32;
        for i in 0..COUNT {
            // Below COUNT, so at most EPHEMERAL_LAST: fits.
            let port = EPHEMERAL_FIRST + ((start + i) % COUNT) as u16;
            if !in_use(port) {
                return Some(port);
            }
        }
        None
    }
}
