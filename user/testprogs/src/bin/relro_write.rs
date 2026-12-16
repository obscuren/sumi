//! Writes into its own RELRO run after start, for the kernel test `relro_write_is_killed`
//! (invariant M6): the run the linker marks read-only after relocation (`PT_GNU_RELRO`: the
//! relocated constants, the dynamic section, the table of addresses) is writable while
//! `sumi-rt`'s start relocates the program and loses write before `main` (`vm_protect`). So
//! the write here must fault, and the kernel kills the program (vector 14).
//!
//! - Started as usual it writes to an entry of [`TABLE`], a constant table of function
//!   pointers: the commonest thing an attacker would change.
//! - Started with a handle named `last` it writes to the last word of the run: the run's
//!   last page is protected too (the linker script ends the run on a page boundary).
//!
//! Before either write it checks what the test rests on, and exits with the number of the
//! first check that failed: 2 the program has no RELRO run, 3 the table does not lie in it,
//! 4 the table does not hold the relocated functions, 5 its ordinary data (the page after
//! the run) is not writable any more. It exits with 1 only if the write went through.
#![no_std]
#![no_main]

use core::arch::asm;
use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::bootstrap;

fn one() -> i64 {
    1
}

fn two() -> i64 {
    2
}

/// Function pointers in a constant: each entry is relocated at start, so the linker puts
/// the table in `.data.rel.ro`, inside the RELRO run.
static TABLE: [fn() -> i64; 2] = [one, two];

/// Ordinary data, in the segment after the run.
static COUNTER: AtomicU64 = AtomicU64::new(7);

unsafe extern "C" {
    /// The file's ELF header, where the kernel loaded the program (the linker defines it).
    static __ehdr_start: u8;
}

/// Stores `value` at `at`. In assembly: the place is a constant to the compiler, which may
/// assume nothing writes it.
fn store(at: usize, value: usize) {
    // SAFETY: none is needed for memory safety here: the store faults, or the test fails.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("str {value}, [{at}]", at=in(reg)at,value=in(reg)value,options(nostack));
        #[cfg(target_arch = "x86_64")]
        asm!("mov qword ptr [{at}], {value}", at = in(reg) at, value = in(reg) value, options(nostack))
    };
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    // SAFETY: `user.ld` puts the file's headers at the start of its first segment, mapped
    // readable at `__ehdr_start`.
    let Some((start, end)) = (unsafe { sumi_elf::reloc::relro_pages(&raw const __ehdr_start) })
    else {
        return 2;
    };
    let slot = (&raw const TABLE).addr();
    if !(start..end).contains(&slot) {
        return 3;
    }
    let table = black_box(&TABLE);
    if table[0]() != 1 || table[1]() != 2 {
        return 4;
    }
    COUNTER.fetch_add(1, Ordering::Relaxed);
    if black_box(&COUNTER).load(Ordering::Relaxed) != 8 {
        return 5;
    }
    if boot.take("last").is_some() {
        store(end - 8, 0);
    } else {
        store(slot, two as fn() -> i64 as usize);
    }
    // Only reached if the store did not fault.
    1
}
