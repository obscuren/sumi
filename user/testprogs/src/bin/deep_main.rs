//! Recurses through 4 MiB of its main stack, then exits with 0, for the kernel test
//! `deep_main_recursion` (invariant M10). The main stack is 8 MiB that are charged a page at
//! a time as they are touched: in a job with room for 4 MiB the recursion returns; in a job
//! capped below that, the touch the job has no frame for kills the program (vector 14,
//! logged as `deep_main: killed: stack page at 0x… over its job's memory budget`).
//!
//! It makes no system call but the runtime's `exit`, so only its own touches fill the stack.
#![no_std]
#![no_main]

use core::hint::black_box;

// Links the runtime (`_start`, the panic handler).
use sumi_rt as _;

/// What one level of [`descend`] keeps on the stack, besides its frame's few words.
const FRAME: usize = 4000;
/// How deep it goes: a little over 4 MiB of stack in all.
const LEVELS: u32 = (4 << 20) / FRAME as u32 + 1;

/// One level: a block the size of a page, written whole (so every page of the stack on the
/// way down is touched, in order, and a frame never jumps over an untouched page), then the
/// next level. Returns the sum of a byte of each level's block, so no level is a tail call.
#[inline(never)]
fn descend(levels: u32) -> u64 {
    let mut block = [0u8; FRAME];
    block[0] = levels as u8;
    black_box(&mut block);
    if levels == 0 {
        return 0;
    }
    descend(levels - 1) + u64::from(black_box(&block)[0] & 1)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    // Every second level adds 1: the levels' own bytes came back intact from the far end.
    let sum = descend(black_box(LEVELS));
    if sum == u64::from(LEVELS.div_ceil(2)) {
        0
    } else {
        1
    }
}
