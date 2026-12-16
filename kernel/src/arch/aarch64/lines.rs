//! QEMU virt PCI INTx pins use SPIs 3 through 6 (INTIDs 35 through 38).
use super::gic::{DIST, read, write};
use core::sync::atomic::{AtomicU8, Ordering};
static VECTORS: [AtomicU8; 4] = [const { AtomicU8::new(0) }; 4];
pub fn covers(id: u32) -> bool {
    (35..=38).contains(&id)
}
pub fn mask(id: u32) {
    write(DIST + 0x184, 1 << (id - 32));
    while read(DIST) & (1 << 31) != 0 {
        core::hint::spin_loop()
    }
}
pub fn unmask(id: u32) {
    write(DIST + 0x104, 1 << (id - 32))
}
pub fn route(id: u32, vector: u8, low: bool, level: bool) -> bool {
    if !covers(id) || low || !level {
        return false;
    }
    mask(id);
    let bit = 1 << (id - 32);
    // Group 1, level sensitive, affinity 0. Caller serializes routing.
    write(DIST + 0x84, read(DIST + 0x84) | bit);
    let priority = DIST + 0x400 + id as usize;
    unsafe { (super::paging::device(priority) as *mut u8).write_volatile(0xa0) };
    write(DIST + 0xc08, read(DIST + 0xc08) & !(3 << (2 * (id - 32))));
    let route = DIST + 0x6000 + 8 * id as usize;
    unsafe { (super::paging::device(route) as *mut u64).write_volatile(0) };
    write(DIST + 0x284, bit);
    VECTORS[(id - 35) as usize].store(vector, Ordering::Release);
    unmask(id);
    true
}
pub(super) fn deliver(id: u32) {
    let vector = VECTORS[(id - 35) as usize].load(Ordering::Acquire);
    crate::object::irq::handle(vector)
}

#[cfg(feature = "ktest")]
pub fn is_masked(id: u32) -> Option<bool> {
    covers(id).then(|| read(DIST + 0x104) & (1 << (id - 32)) == 0)
}
