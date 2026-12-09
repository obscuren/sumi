//! A program whose file asks for a 16 KiB main stack (`build.rs` links it with
//! `-z stack-size=16384`), for the kernel test `stack_small_runs` (invariant M10): a request
//! below the least a stack may be is raised to it, so it runs on 64 KiB.
//!
//! - Started as usual it uses 48 KiB of stack, which only a stack raised to 64 KiB holds, and
//!   exits with 0.
//! - Started with a handle named `overflow` it uses 128 KiB: 64 KiB down it writes to the
//!   unmapped guard page below its stack and is killed by the page fault (vector 14, logged
//!   as any fault is). It exits (with 1) only if nothing stopped it.
#![no_std]
#![no_main]

use core::hint::black_box;

use sumi_rt::bootstrap;

/// What one level of [`descend`] keeps on the stack, besides its frame's few words.
const FRAME: usize = 4000;

/// One level: a block the size of a page, written whole, then the next level (see
/// `deep_main`). Returns how many levels it went.
#[inline(never)]
fn descend(levels: u32) -> u64 {
    let mut block = [0u8; FRAME];
    block[0] = levels as u8;
    black_box(&mut block);
    if levels == 0 {
        return 0;
    }
    descend(levels - 1) + u64::from(black_box(&block)[0] != 0)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("overflow").is_some() {
        descend(black_box((128 << 10) / FRAME as u32));
        return 1;
    }
    let levels = (48 << 10) / FRAME as u32;
    if descend(black_box(levels)) == u64::from(levels) {
        0
    } else {
        2
    }
}
