//! Guarded kernel stack mappings in the shared kernel page tables.
use crate::arch::tlb;
use x86_64::VirtAddr;

pub fn invalidate(bottom: u64, top: u64) {
    tlb::shootdown(tlb::all_cores(), VirtAddr::new(bottom)..VirtAddr::new(top));
}
