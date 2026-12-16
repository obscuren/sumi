//! Compile-time selection. Callers use the active backend through arch.
#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "aarch64")]
pub(crate) use aarch64::{
    PhysAddr, clock, context, display, entropy, interrupts, its, lines, paging, pci, percpu, power,
    smp, stack_pages, syscall, tlb, uaccess, uart as serial, vectors, vm,
};
#[cfg(target_arch = "x86_64")]
pub(crate) use x86_64::*;

#[cfg(all(feature = "ktest", target_arch = "aarch64"))]
pub(crate) use aarch64::gic;
