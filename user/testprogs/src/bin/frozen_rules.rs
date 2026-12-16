//! Checks through the system calls that a boot module's memory object is frozen (phase 7.8
//! Task 1; invariants B2, M6): it refuses every write, a writable mapping by either call and a
//! DMA pin, whatever rights a handle to it has, while reading it and mapping it executable
//! still work. Exits with 0 if every rule held, otherwise with the number of the first check
//! that failed. Its bootstrap: `image` (a handle to the module's object, the ramdisk's since
//! phase 10 stage 4, that the test forged with `VMO_FROZEN_RIGHTS | WRITE`, which no system
//! call makes) and `dma` (a DMA object).
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_WRITE, bootstrap, dma_pin, dma_unpin, touch_stack, vm_unmap,
    vmo_create, vmo_map, vmo_map_range, vmo_read, vmo_unmap, vmo_write,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;

/// Free user addresses for the mappings: below every zone a position-independent program
/// uses (its image is at 1 TiB or above, `sumi_abi::layout`).
const A: u64 = 0x1000_0000;
const B: u64 = 0x4000_0000;
const C: u64 = 0x5000_0000;

/// The most pages of an image the DMA check's address buffer holds (64 MiB of image): the
/// check makes sure the image has no more, so that a refused pin is refused for the image's
/// own sake and never for a buffer that is too short (pre-flight A6).
const OUT_PAGES: usize = 16 * 1024;

/// How far down the stack the program reaches (rule E1).
const REACH: usize = 16 << 10;

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping.
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    touch_stack(REACH);
    let mut boot = bootstrap();
    let (Some(image), Some(dma)) = (boot.take("image"), boot.take("dma")) else {
        return 1;
    };
    frozen(image, dma)
}

/// The rules, in order: reads, then the refusals (before anything maps the image executable,
/// so that none is refused for W^X's sake), then an executable mapping.
fn frozen(image: Handle, dma: Handle) -> i64 {
    // It reads.
    let mut first = [0u8; 64];
    check!(10, vmo_read(image, 0, &mut first) == Ok(()));
    // No more pages than the address buffer below holds.
    let mut one = [0u8; 1];
    check!(
        11,
        vmo_read(image, OUT_PAGES as u64 * PAGE, &mut one) == Err(Error::Invalid)
    );

    // Written by the kernel: refused, an empty write too.
    check!(20, vmo_write(image, 0, b"x") == Err(Error::Invalid));
    check!(21, vmo_write(image, 0, b"") == Err(Error::Invalid));
    let mut again = [0u8; 64];
    check!(22, vmo_read(image, 0, &mut again) == Ok(()));
    check!(23, again == first);

    // Mapped writable, whole or in part: refused. The same range read-only is fine, so the
    // refusal is the object's.
    check!(30, vmo_map(image, A, MAP_WRITE) == Err(Error::Invalid));
    check!(
        31,
        vmo_map_range(image, C, 0, PAGE, MAP_WRITE) == Err(Error::Invalid)
    );
    check!(32, vmo_map_range(image, C, 0, PAGE, 0) == Ok(()));
    check!(33, peek(C) == first[0]);
    check!(34, vm_unmap(C, PAGE) == Ok(()));

    // Pinned for DMA: the same call pins an object of the program's own, and refuses the
    // image without writing any frame's address out.
    let Ok(out) = vmo_create(OUT_PAGES as u64 * 8) else {
        return 40;
    };
    check!(41, vmo_map(out, B, MAP_WRITE) == Ok(B));
    // SAFETY: `B` maps `OUT_PAGES * 8` writable bytes of `out` until the unmap below, and
    // nothing else in the program refers to them.
    let addresses = unsafe { core::slice::from_raw_parts_mut(B as *mut u64, OUT_PAGES) };
    let Ok(plain) = vmo_create(PAGE) else {
        return 42;
    };
    check!(43, dma_pin(dma, plain, addresses) == Ok(1));
    check!(44, addresses[0] != 0);
    check!(45, dma_unpin(dma, plain) == Ok(()));
    addresses[0] = 0;
    check!(46, dma_pin(dma, image, addresses) == Err(Error::Invalid));
    check!(47, addresses.iter().all(|&a| a == 0));
    check!(48, vmo_unmap(B) == Ok(()));

    // Mapped executable: fine, and it shows the image's bytes.
    check!(50, vmo_map(image, A, MAP_EXEC) == Ok(A));
    check!(51, peek(A) == first[0]);
    check!(52, vmo_unmap(A) == Ok(()));
    0
}
