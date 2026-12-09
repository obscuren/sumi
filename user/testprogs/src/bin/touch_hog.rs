//! Touches of a fill-on-touch memory object that must kill the program, for the kernel tests.
//! Its bootstrap passes one of these names (any object will do):
//! - `hog`: maps a 2 MiB object and writes to its pages one after another, in a job capped
//!   below that: the touch the job has no frame for kills it (vector 14, logged as over the
//!   job's memory budget).
//! - `readonly`: maps an object read-only and writes to a page of it that was never touched:
//!   killed as any write through a read-only mapping is.
//!
//! It exits (with 1) only if nothing killed it; 100 without a part to play.
#![no_std]
#![no_main]

use sumi_rt::{MAP_WRITE, bootstrap, vmo_create_on_touch, vmo_map};

const PAGE: u64 = 4096;
/// A free user address (the program's image is at 1 TiB or above).
const A: u64 = 0x1000_0000;
/// The pages of the object [`hog`] maps.
const PAGES: u64 = 512;

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live mapping; a write the mapping does not
    // allow kills the program, which is what is tested.
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("hog").is_some() {
        hog()
    } else if boot.take("readonly").is_some() {
        readonly()
    } else {
        100
    }
}

fn hog() -> i64 {
    let Ok(h) = vmo_create_on_touch(PAGES * PAGE) else {
        return 2;
    };
    if vmo_map(h, A, MAP_WRITE) != Ok(A) {
        return 3;
    }
    for i in 0..PAGES {
        poke(A + i * PAGE, 1);
    }
    1
}

fn readonly() -> i64 {
    let Ok(h) = vmo_create_on_touch(4 * PAGE) else {
        return 2;
    };
    if vmo_map(h, A, 0) != Ok(A) {
        return 3;
    }
    poke(A + PAGE, 1);
    1
}
