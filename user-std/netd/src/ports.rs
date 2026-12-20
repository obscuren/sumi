//! Ephemeral ports (phase 11 spec §5.3): 49152–65535, handed out in turn from a random start
//! (`random_get` seeds it), skipping ports in use.

/// The first ephemeral port.
pub const EPHEMERAL_FIRST: u16 = 49152;
/// The last ephemeral port.
pub const EPHEMERAL_LAST: u16 = 65535;

/// How many ephemeral ports there are.
const COUNT: u32 = (EPHEMERAL_LAST - EPHEMERAL_FIRST) as u32 + 1;

/// The next ephemeral port to try.
#[derive(Debug)]
pub struct Ephemeral {
    /// An offset from [`EPHEMERAL_FIRST`], below [`COUNT`].
    cursor: u32,
}

impl Ephemeral {
    /// Starts at the port `seed` picks.
    pub fn new(seed: u64) -> Ephemeral {
        Ephemeral {
            // Below COUNT: fits.
            cursor: (seed % u64::from(COUNT)) as u32,
        }
    }

    /// The next port for which `in_use` is false, wrapping after the last; `None` if every
    /// port is in use. The one after it is tried next time.
    pub fn next(&mut self, in_use: impl Fn(u16) -> bool) -> Option<u16> {
        for _ in 0..COUNT {
            // Below COUNT, so at most EPHEMERAL_LAST: fits.
            let port = EPHEMERAL_FIRST + self.cursor as u16;
            self.cursor = (self.cursor + 1) % COUNT;
            if !in_use(port) {
                return Some(port);
            }
        }
        None
    }
}
