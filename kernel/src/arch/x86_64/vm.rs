//! Page-table operations used by the shared address-space code.
use x86_64::registers::control::{Cr3, Cr3Flags};
pub use x86_64::structures::paging::{PageTableFlags, PhysFrame};
pub use x86_64::{PhysAddr, VirtAddr};

pub fn current() -> PhysFrame {
    Cr3::read().0
}
/// # Safety
/// The caller keeps the new root and the current kernel mappings alive.
pub unsafe fn activate(root: PhysFrame) {
    unsafe { Cr3::write(root, Cr3Flags::empty()) }
}
pub fn block(raw: u64) -> bool {
    raw & PageTableFlags::HUGE_PAGE.bits() != 0
}
pub fn readonly(raw: u64) -> u64 {
    raw & !PageTableFlags::WRITABLE.bits()
}
pub fn invalidate_page(va: VirtAddr) {
    x86_64::instructions::tlb::flush(va)
}
