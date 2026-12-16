//! The pool of device interrupt vectors, [`DEVICE_VECTOR_FIRST`]`..=`[`DEVICE_VECTOR_LAST`]
//! (112 vectors), from which interrupt objects take theirs (`object::irq`).
//!
//! Vectors are handed out round-robin: a cursor moves past each allocation, so a vector that is
//! freed is reused only after the pool wraps. A late interrupt on a vector just freed (already
//! in flight when its object died) so finds no owner, or an old one, not the next.
//!
//! The pool lies clear of the vectors the kernel uses otherwise: the timer (0x20), the ktests'
//! (0x40, 0x41, 0x42, 0xC8), phase 5's IPIs (0xF0–0xF3) and the spurious vector (0xFF).
//!
//! # Locks
//!
//! An `IrqSpinLock`, the last of the side chain "irq table → I/O APIC → vector pool": an
//! interrupt object's teardown (in thread context, interrupts on) frees its vector under the
//! irq table's lock.

use crate::sync::IrqSpinLock;

/// The first and last device vectors.
pub const DEVICE_VECTOR_FIRST: u8 = 0x50;
pub const DEVICE_VECTOR_LAST: u8 = 0xBF;
/// How many there are.
pub const DEVICE_VECTORS: usize = (DEVICE_VECTOR_LAST - DEVICE_VECTOR_FIRST) as usize + 1;

const _: () = assert!(DEVICE_VECTORS == 112 && DEVICE_VECTORS <= 128);

struct Pool {
    /// Bit `i`: vector `DEVICE_VECTOR_FIRST + i` is taken.
    used: u128,
    /// Where the next search starts: just past the last vector handed out.
    cursor: usize,
}

static POOL: IrqSpinLock<Pool> = IrqSpinLock::new(Pool { used: 0, cursor: 0 });

/// The index of `vector` in the pool, if it is a device vector.
pub fn index(vector: u8) -> Option<usize> {
    (DEVICE_VECTOR_FIRST..=DEVICE_VECTOR_LAST)
        .contains(&vector)
        .then(|| usize::from(vector - DEVICE_VECTOR_FIRST))
}

/// Takes the next free vector at or after the cursor (wrapping); `None` if every one is taken.
pub fn alloc() -> Option<u8> {
    let mut pool = POOL.lock();
    let start = pool.cursor;
    for i in (0..DEVICE_VECTORS).map(|k| (start + k) % DEVICE_VECTORS) {
        if pool.used & (1 << i) == 0 {
            pool.used |= 1 << i;
            pool.cursor = (i + 1) % DEVICE_VECTORS;
            // `i` < 112, so the sum stays below 0xC0.
            return Some(DEVICE_VECTOR_FIRST + i as u8);
        }
    }
    None
}

/// Gives `vector` back. Panics if it is not a device vector that is taken: only the owner of a
/// vector frees it, once.
pub fn free(vector: u8) {
    let i = index(vector).expect("vectors: not a device vector");
    let mut pool = POOL.lock();
    assert!(
        pool.used & (1 << i) != 0,
        "vectors: {vector:#x} freed twice"
    );
    pool.used &= !(1 << i);
}

/// How many vectors are free.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
pub fn free_count() -> usize {
    DEVICE_VECTORS - POOL.lock().used.count_ones() as usize
}

/// Whether `vector` is a device vector that is free (ktest builds).
#[cfg(feature = "ktest")]
pub fn is_free(vector: u8) -> bool {
    index(vector).is_some_and(|i| POOL.lock().used & (1 << i) == 0)
}
