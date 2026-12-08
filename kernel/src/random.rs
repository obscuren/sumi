//! The kernel's random source (consoles plan 7b, Task 2): one generator for the whole kernel,
//! behind `random_get` (`std`'s `HashMap` keys, password salts).
//!
//! **The generator.** ChaCha20 (RFC 8439's block function, `sumi-chacha`) with a 256-bit key
//! and a 64-bit block counter (its low half is the RFC's counter, its high half the nonce's
//! first word). [`init`] seeds the key at boot from four 64-bit values of `RDSEED` (else
//! `RDRAND`, each tried up to 10 times: `cpu::rdseed64`, `cpu::rdrand64`), mixed with the TSC;
//! without either instruction from the TSC alone, with a warning. Each request takes the
//! first 32 bytes of its first block as the next key and hands out the bytes after them (fast
//! key erasure): once it returns, the key that made its bytes is gone, so nothing read from
//! the kernel later gives back bytes handed out earlier. After every 1 MiB handed out, a fresh
//! `RDRAND` value is mixed into the key (the TSC if the CPU has no `RDRAND`).
//!
//! **Mixing.** A value is mixed into the key by replacing the key with the first 32 bytes of
//! the block of the old key whose nonce holds the value and a 1 in its last word (the output's
//! blocks have 0 there), so a mix never repeats an output block.
//!
//! **Locking.** The generator lives under one `IrqSpinLock`, a leaf (invariant L6: nothing is
//! taken under it). A request is at most [`RANDOM_GET_MAX`] bytes, so a hold is constant work
//! (invariant L7): at most [`BLOCKS_PER_REQUEST_MAX`] blocks, one more to mix every 1 MiB
//! (with at most 10 `RDRAND` tries), and copies into a kernel buffer of at most 256 bytes.
//! `random_get` copies that buffer to user memory after the lock is let go.

use core::sync::atomic::{Ordering, compiler_fence};

use sumi_abi::RANDOM_GET_MAX;

use crate::arch::x86_64::cpu;
use crate::klog::{kok, kwarn};
use crate::sync::IrqSpinLock;
use crate::time;

/// The bytes of a ChaCha20 block.
const BLOCK_BYTES: usize = 64;
/// The bytes of a key.
const KEY_BYTES: usize = 32;
/// The most blocks one request makes under the lock: the next key and [`RANDOM_GET_MAX`]
/// bytes after it.
pub const BLOCKS_PER_REQUEST_MAX: u64 = (KEY_BYTES + RANDOM_GET_MAX).div_ceil(BLOCK_BYTES) as u64;
// Invariant L7 names this bound: a request is at most 5 blocks (6 with a mix).
const _: () = assert!(BLOCKS_PER_REQUEST_MAX == 5);
/// Bytes handed out between two fresh `RDRAND` values mixed into the key.
const MIX_EVERY_BYTES: u64 = 1 << 20;
/// The last nonce word of a mix's block; an output block has 0 there.
const MIX_DOMAIN: u32 = 1;

/// Where the seed came from, weakest last.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Source {
    Rdseed,
    Rdrand,
    Clock,
}

/// The generator's state.
struct Generator {
    key: [u32; 8],
    /// The next block's number.
    counter: u64,
    /// Bytes handed out since the last mix.
    since_mix: u64,
    /// Whether [`init`] has run.
    seeded: bool,
}

/// The one generator (a leaf lock, L6).
static GENERATOR: IrqSpinLock<Generator> = IrqSpinLock::new(Generator {
    key: [0; 8],
    counter: 0,
    since_mix: 0,
    seeded: false,
});

/// The little-endian words of 32 bytes.
fn key_words(bytes: &[u8; KEY_BYTES]) -> [u32; 8] {
    core::array::from_fn(|i| {
        u32::from_le_bytes([
            bytes[4 * i],
            bytes[4 * i + 1],
            bytes[4 * i + 2],
            bytes[4 * i + 3],
        ])
    })
}

/// Overwrites `bytes` with zeros, in a way the compiler keeps although nothing reads them
/// afterwards: key material left on a stack would undo the key's erasure.
fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusive reference.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

impl Generator {
    /// The next output block, into `out`.
    fn next_block(&mut self, out: &mut [u8; BLOCK_BYTES]) {
        let nonce = [(self.counter >> 32) as u32, 0, 0];
        sumi_chacha::block(&self.key, self.counter as u32, &nonce, out);
        self.counter = self.counter.wrapping_add(1);
        #[cfg(feature = "ktest")]
        crate::sched::budget::step();
    }

    /// Mixes `value` into the key (see the module docs).
    fn mix(&mut self, value: u64) {
        let mut out = [0u8; BLOCK_BYTES];
        let nonce = [value as u32, (value >> 32) as u32, MIX_DOMAIN];
        sumi_chacha::block(&self.key, 0, &nonce, &mut out);
        let mut next = [0u8; KEY_BYTES];
        next.copy_from_slice(&out[..KEY_BYTES]);
        self.key = key_words(&next);
        wipe(&mut out);
        wipe(&mut next);
        #[cfg(feature = "ktest")]
        crate::sched::budget::step();
    }

    /// Fills `buf` (at most [`RANDOM_GET_MAX`] bytes) and replaces the key (fast key erasure).
    fn fill(&mut self, buf: &mut [u8]) {
        if self.since_mix >= MIX_EVERY_BYTES {
            self.mix(cpu::rdrand64().unwrap_or_else(time::rdtsc));
            self.since_mix = 0;
        }
        let mut block = [0u8; BLOCK_BYTES];
        self.next_block(&mut block);
        let mut next = [0u8; KEY_BYTES];
        next.copy_from_slice(&block[..KEY_BYTES]);
        let first = buf.len().min(BLOCK_BYTES - KEY_BYTES);
        buf[..first].copy_from_slice(&block[KEY_BYTES..KEY_BYTES + first]);
        for piece in buf[first..].chunks_mut(BLOCK_BYTES) {
            self.next_block(&mut block);
            piece.copy_from_slice(&block[..piece.len()]);
        }
        self.key = key_words(&next);
        self.since_mix += buf.len() as u64;
        wipe(&mut block);
        wipe(&mut next);
    }
}

/// One 64-bit seed value and where it came from: `RDSEED`, else `RDRAND`, else the TSC.
fn seed_value() -> (u64, Source) {
    if let Some(value) = cpu::rdseed64() {
        (value, Source::Rdseed)
    } else if let Some(value) = cpu::rdrand64() {
        (value, Source::Rdrand)
    } else {
        (time::rdtsc(), Source::Clock)
    }
}

/// Seeds the generator (see the module docs) and logs where the seed came from: `seeded from
/// RDSEED` or `seeded from RDRAND` (ok, the weakest source any of the four values came from),
/// or a warning if neither instruction gave one. Call once, at boot, after `time::init` and
/// `klog::init`, before anything asks for random bytes.
pub fn init() {
    let tsc = time::rdtsc();
    let mut seed = [0u8; KEY_BYTES];
    let mut source = Source::Rdseed;
    let (pieces, _) = seed.as_chunks_mut::<8>();
    for piece in pieces {
        let (value, from) = seed_value();
        *piece = value.to_le_bytes();
        source = source.max(from);
    }
    {
        let mut g = GENERATOR.lock();
        g.key = key_words(&seed);
        g.mix(tsc);
        g.seeded = true;
    }
    wipe(&mut seed);
    match source {
        Source::Rdseed => kok!(tag: "random", "seeded from RDSEED"),
        Source::Rdrand => kok!(tag: "random", "seeded from RDRAND"),
        Source::Clock => {
            kwarn!(tag: "random", "no RDSEED or RDRAND; seeded from the clock only");
        }
    }
}

/// Fills `buf` with random bytes from the generator. `buf` holds at most [`RANDOM_GET_MAX`]
/// bytes (asserted: callers check user lengths first), so the hold of the generator's lock is
/// constant work. Panics if [`init`] has not run.
pub fn fill(buf: &mut [u8]) {
    assert!(
        buf.len() <= RANDOM_GET_MAX,
        "random: a request of {} bytes",
        buf.len()
    );
    let mut g = GENERATOR.lock();
    assert!(g.seeded, "random: asked before it was seeded");
    g.fill(buf);
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::sched::budget;

    ktest!(random_differs_and_fills, {
        let mut a = [0u8; RANDOM_GET_MAX];
        let mut b = [0u8; RANDOM_GET_MAX];
        fill(&mut a);
        fill(&mut b);
        assert_ne!(a, b, "two requests gave the same bytes");
        // 1000 requests of 256 bytes: a byte value missing from all 256 000 has odds of about
        // 256 · e^-1000.
        let mut seen = [false; 256];
        for _ in 0..1000 {
            fill(&mut a);
            for &byte in &a {
                seen[byte as usize] = true;
            }
        }
        let unseen = seen.iter().filter(|&&s| !s).count();
        assert_eq!(unseen, 0, "{unseen} byte values never came");
    });

    ktest!(random_request_is_constant_work, {
        // L7: a request of the most bytes takes at most `BLOCKS_PER_REQUEST_MAX` blocks under
        // the lock, plus one to mix every 1 MiB (a step each); 4100 requests of 256 bytes
        // (1 049 600 bytes) pass the 1 MiB mark at least once.
        let mut buf = [0u8; RANDOM_GET_MAX];
        let mut most = 0;
        for _ in 0..4100 {
            let ((), steps) = budget::measure(|| fill(&mut buf));
            most = most.max(steps);
        }
        // Every request of 256 bytes takes 5 blocks; the one that passed the mark, one more.
        assert_eq!(
            most,
            BLOCKS_PER_REQUEST_MAX + 1,
            "a request took {most} steps"
        );
        // Not at the mark, so no mix.
        GENERATOR.lock().since_mix = 0;
        let ((), short) = budget::measure(|| fill(&mut buf[..32]));
        assert_eq!(short, 1, "32 bytes and the next key take one block");
        crate::klog::kinfo!(tag: "random", "a 256-byte request took at most {most} steps");
    });
}
