//! The kernel's random source (consoles plan 7b, Task 2): one generator for the whole kernel,
//! behind `random_get` (`std`'s `HashMap` keys, password salts).
//!
//! **The generator.** ChaCha20 (RFC 8439's block function, `sumi-chacha`) with a 256-bit key
//! and a 64-bit block counter (its low half is the RFC's counter, its high half the nonce's
//! first word). Boot mixes four hardware seed words (RDSEED or RNDRRS, then
//! RDRAND or RNDR, each tried up to ten times) with the architecture counter.
//! Counter fallback produces a warning. Each request takes the
//! first 32 bytes of its first block as the next key and hands out the bytes after them (fast
//! key erasure): once it returns, the key that made its bytes is gone, so nothing read from
//! the kernel later gives back bytes handed out earlier. After every 1 MiB handed out, a fresh
//! hardware random word is mixed into the key (counter if unavailable).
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
//!
//! **Wiping.** Fast key erasure holds only if no copy of an old key, nor of bytes handed out,
//! stays in kernel memory. Every array that held one is wiped with volatile writes once used
//! (`sumi_chacha::block`'s state, this module's blocks and keys, the seed, and `random_get`'s
//! buffer after its copy, whether it faulted or not). The compiler also spills key words to
//! stack slots no code names: so the work runs in frames of its own (`Generator::fill`,
//! `Generator::mix` and [`seed`] are never inlined), and once they return the caller
//! overwrites [`SCRUB_BYTES`] of the stack below itself ([`scrub_stack`]), which covers their
//! frames and `block`'s. Registers are not cleared: the next code to run overwrites them, and
//! a context switch saves only a thread's own.

use sumi_abi::RANDOM_GET_MAX;
use sumi_chacha::wipe_bytes;

use crate::arch::entropy;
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
/// The stack [`scrub_stack`] overwrites below its caller: more than the frames of
/// `Generator::fill` (or `seed`, with `Generator::mix`) and `sumi_chacha::block` together
/// (`random_leaves_nothing_on_the_stack` checks 4 KiB below the caller).
const SCRUB_BYTES: usize = 1024;

/// Where the seed came from, weakest last.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Source {
    Seed,
    Random,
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
/// afterwards: random bytes or key material left in kernel memory would undo the key's
/// erasure (`sumi_chacha::wipe_bytes`).
pub fn wipe(bytes: &mut [u8]) {
    wipe_bytes(bytes);
}

/// Overwrites [`SCRUB_BYTES`] of the stack just below the caller's frame with zeros: where the
/// frames of the calls it has just made were, with whatever key words and bytes the compiler
/// spilled there. Never inlined, so its array lies below the caller's frame.
#[inline(never)]
fn scrub_stack() {
    let mut area = [0u8; SCRUB_BYTES];
    wipe(&mut area);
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

    /// Mixes `value` into the key (see the module docs). Never inlined: see "Wiping".
    #[inline(never)]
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
    /// Never inlined: see "Wiping".
    #[inline(never)]
    fn fill(&mut self, buf: &mut [u8]) {
        if self.since_mix >= MIX_EVERY_BYTES {
            self.mix(entropy::random_word().unwrap_or_else(time::rdtsc));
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

/// Prefer a fresh hardware seed, then a hardware random word, then the counter.
fn seed_value() -> (u64, Source) {
    if let Some(value) = entropy::seed_word() {
        (value, Source::Seed)
    } else if let Some(value) = entropy::random_word() {
        (value, Source::Random)
    } else {
        (time::rdtsc(), Source::Clock)
    }
}

/// Report the weakest source contributing to the boot seed.
pub fn init(boot_seed: Option<&mut [u8]>) {
    let supplied = boot_seed.as_ref().is_some_and(|s| s.len() >= KEY_BYTES);
    let source = seed(boot_seed);
    scrub_stack();
    let (seed, random) = (entropy::SEED_NAME, entropy::RANDOM_NAME);
    match source {
        Source::Seed => kok!(tag: "random", "seeded from {}", seed),
        Source::Random => kok!(tag: "random", "seeded from {}", random),
        Source::Clock if supplied => kok!(tag: "random", "seeded from device tree rng-seed"),
        Source::Clock => {
            kwarn!(tag: "random", "{} and {} failed for a seed value: it came from the clock", seed, random)
        }
    }
}

/// Seeds the generator for [`init`] and returns the weakest source a seed value came from.
/// Never inlined: see "Wiping".
#[inline(never)]
fn seed(boot_seed: Option<&mut [u8]>) -> Source {
    let tsc = time::rdtsc();
    let mut seed = [0u8; KEY_BYTES];
    let mut source = Source::Seed;
    let (pieces, _) = seed.as_chunks_mut::<8>();
    for piece in pieces {
        let (value, from) = seed_value();
        *piece = value.to_le_bytes();
        source = source.max(from);
    }
    {
        let mut g = GENERATOR.lock();
        g.key = key_words(&seed);
        // Mix the firmware contribution separately. Keep CPU entropy even
        // if a virtual machine supplies the same DTB on more than one boot.
        if let Some(bytes) = boot_seed {
            for word in bytes.as_chunks::<8>().0.iter().take(KEY_BYTES / 8) {
                g.mix(u64::from_le_bytes(*word));
            }
            wipe(bytes);
        }
        g.mix(tsc);
        g.seeded = true;
    }
    wipe(&mut seed);
    source
}

/// Fills `buf` with random bytes from the generator. `buf` holds at most [`RANDOM_GET_MAX`]
/// bytes (asserted: callers check user lengths first), so the hold of the generator's lock is
/// constant work. Panics if [`init`] has not run. Scrubs the stack below itself before it
/// returns ([`scrub_stack`]); `buf` is the caller's to wipe once used ([`wipe`]).
pub fn fill(buf: &mut [u8]) {
    assert!(
        buf.len() <= RANDOM_GET_MAX,
        "random: a request of {} bytes",
        buf.len()
    );
    {
        let mut g = GENERATOR.lock();
        assert!(g.seeded, "random: asked before it was seeded");
        g.fill(buf);
    }
    scrub_stack();
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::sched::budget;

    /// The bytes below the stack pointer `random_leaves_nothing_on_the_stack` looks at: far
    /// more than a `random_get` call's frames take.
    const RESIDUE_WINDOW: usize = 4096;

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

    ktest!(random_leaves_nothing_on_the_stack, {
        // X10: a `random_get` call (here from a kernel thread, so its copy to user memory
        // fails with `Fault` after the bytes are made) leaves on the stack neither a word of
        // the key it made them with nor 8 bytes in a row of what it made. The stack below the
        // stack pointer is copied out right after the call, with interrupts off so nothing
        // else writes there meanwhile; only then is the expected output computed.
        use alloc::vec;
        use alloc::vec::Vec;
        use sumi_abi::{Error, SYS_RANDOM_GET};
        let mut below = vec![0u8; RESIDUE_WINDOW];
        let (key, counter) = {
            let mut g = GENERATOR.lock();
            // No mix in this request: its first block is the old key's block `counter`.
            g.since_mix = 0;
            (g.key, g.counter)
        };
        let result = crate::arch::interrupts::without_interrupts(|| {
            let result =
                crate::user::syscalls::dispatch(SYS_RANDOM_GET, [0x40_0000, 256, 0, 0, 0, 0]);
            let sp: usize;
            // SAFETY: reads the stack pointer only.
            #[cfg(target_arch = "aarch64")]
            unsafe {
                core::arch::asm!("mov {}, sp",out(reg)sp,options(nomem,nostack))
            };
            #[cfg(target_arch = "x86_64")]
            unsafe {
                core::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack))
            };
            // SAFETY: the window lies in this thread's kernel stack (64 KiB, and this test
            // runs far from its bottom), mapped and readable; nothing below the stack pointer
            // is live, and `below` is a heap buffer of the window's length.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (sp - RESIDUE_WINDOW) as *const u8,
                    below.as_mut_ptr(),
                    RESIDUE_WINDOW,
                );
            }
            result
        });
        assert_eq!(result, Error::Fault as i64);
        let (words, _) = below.as_chunks::<4>();
        let key_words = words
            .iter()
            .filter(|w| key.contains(&u32::from_le_bytes(**w)))
            .count();
        // The bytes the call made: the old key's block `counter` after its first 32 bytes (the
        // next key), then blocks `counter + 1` to `counter + 4`.
        let mut made = Vec::with_capacity(RANDOM_GET_MAX);
        let mut block = [0u8; BLOCK_BYTES];
        for i in 0..BLOCKS_PER_REQUEST_MAX {
            let n = counter + i;
            sumi_chacha::block(&key, n as u32, &[(n >> 32) as u32, 0, 0], &mut block);
            made.extend_from_slice(if i == 0 { &block[KEY_BYTES..] } else { &block });
        }
        made.truncate(RANDOM_GET_MAX);
        let mut runs: Vec<[u8; 8]> = made.windows(8).map(|w| w.try_into().unwrap()).collect();
        runs.sort_unstable();
        let output_runs = below
            .windows(8)
            .filter(|w| runs.binary_search(&(*w).try_into().unwrap()).is_ok())
            .count();
        crate::klog::kinfo!(tag: "random", "below the stack: {key_words} key words, {output_runs} runs of output");
        assert_eq!(key_words, 0, "words of the old key left on the stack");
        assert_eq!(output_runs, 0, "output left on the stack");
    });
}
