//! EL1 four-level page tables. All address spaces use the same TTBR1.
//! Only the lower-half TTBR0 is exchanged during a context switch.
pub use super::PhysAddr;
use super::paging::{ADDRESS, normal_attr, table_ptr};
pub use super::stack_pages::VirtAddr;
use core::{
    arch::asm,
    ops::{Add, Sub},
};

impl PhysAddr {
    pub fn align_down(self, align: u64) -> Self {
        Self::new(self.as_u64() & !(align - 1))
    }
    #[cfg(feature = "ktest")]
    pub fn align_up(self, align: u64) -> Self {
        Self::new(self.as_u64().next_multiple_of(align))
    }
}

impl Add<u64> for PhysAddr {
    type Output = Self;
    fn add(self, n: u64) -> Self {
        Self::new(self.as_u64().checked_add(n).unwrap())
    }
}
impl Sub for PhysAddr {
    type Output = u64;
    fn sub(self, other: Self) -> u64 {
        self.as_u64() - other.as_u64()
    }
}

impl VirtAddr {
    pub fn zero() -> Self {
        Self::new(0)
    }
    pub fn align_down(self, align: u64) -> Self {
        Self::new(self.as_u64() & !(align - 1))
    }
    pub fn p4_index(self) -> u16 {
        ((self.as_u64() >> 39) & 511) as u16
    }
    pub fn p3_index(self) -> u16 {
        ((self.as_u64() >> 30) & 511) as u16
    }
    pub fn p2_index(self) -> u16 {
        ((self.as_u64() >> 21) & 511) as u16
    }
    pub fn p1_index(self) -> u16 {
        ((self.as_u64() >> 12) & 511) as u16
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysFrame(PhysAddr);
impl PhysFrame {
    pub fn containing_address(addr: PhysAddr) -> Self {
        Self(addr.align_down(4096))
    }
    pub fn start_address(self) -> PhysAddr {
        self.0
    }
}

bitflags::bitflags! {
    /// Software bits 55-57 track write permission, device ownership and
    /// device memory type. Hardware write permission is the inverse of AP[2].
    #[derive(Debug,Clone,Copy,PartialEq,Eq)]
    pub struct PageTableFlags:u64 {
        const PRESENT=1;
        const USER_ACCESSIBLE=1<<6;
        const WRITABLE=1<<55;
        const NO_EXECUTE=1<<54;
        const DEVICE_OWNED=1<<56;
        const NO_CACHE=1<<57;
    }
}

pub fn current() -> PhysFrame {
    let root: u64;
    unsafe { asm!("mrs {},ttbr0_el1",out(reg)root) };
    PhysFrame(PhysAddr::new(root & ADDRESS))
}

pub fn kernel() -> PhysFrame {
    let root: u64;
    unsafe { asm!("mrs {},ttbr1_el1",out(reg)root) };
    PhysFrame(PhysAddr::new(root & ADDRESS))
}

/// # Safety
/// Incoming TTBR0 names a live tree. IRQs masked until the switch completes.
pub unsafe fn activate(root: PhysFrame) {
    unsafe { super::paging::switch_root(root.0.as_u64()) }
}

pub fn publish() {
    unsafe { asm!("dsb ishst", "isb", options(nostack)) };
}

pub fn block(raw: u64) -> bool {
    raw & 3 == 1
}

pub fn uncached(raw: u64) -> bool {
    (raw >> 2) & 7 == 7
}

pub fn leaf(frame: PhysAddr, flags: PageTableFlags) -> u64 {
    let mair: u64;
    unsafe { asm!("mrs {},mair_el1",out(reg)mair) };
    let attr = if flags.contains(PageTableFlags::NO_CACHE) {
        7
    } else {
        normal_attr(mair)
    };
    let mut desc =
        frame.as_u64() | flags.bits() | (1 << 53) | (1 << 10) | (3 << 8) | (attr << 2) | 3;
    if !flags.contains(PageTableFlags::WRITABLE) {
        desc |= 1 << 7;
    }
    if flags.contains(PageTableFlags::USER_ACCESSIBLE) {
        desc |= 1 << 11;
    }
    desc
}

pub fn readonly(raw: u64) -> u64 {
    (raw & !PageTableFlags::WRITABLE.bits()) | (1 << 7)
}

/// Synchronize freshly generated instructions with instruction fetch on
/// all cores. The writer used the kernel's direct mapping.
pub fn sync_code(frame: PhysAddr) {
    let ctr: u64;
    unsafe { asm!("mrs {},ctr_el0",out(reg)ctr) };
    let line = 4usize << ((ctr >> 16) & 15);
    let alias = table_ptr(frame.as_u64()) as usize;
    for offset in (0..4096).step_by(line) {
        unsafe { asm!("dc cvau, {}",in(reg)(alias+offset),options(nostack)) };
    }
    unsafe { asm!("dsb ish", "ic ialluis", "dsb ish", "isb") };
}

/// # Safety
/// The caller has exclusive writer access to this leaf. Break the old
/// mapping and wait for every PE before changing its frame or attributes.
pub unsafe fn replace(slot: *mut u64, old: u64, new: u64) {
    if old & 1 != 0 {
        unsafe { slot.write_volatile(0) };
        invalidate();
    }
    unsafe { slot.write_volatile(new) };
    publish();
}

pub fn invalidate() {
    unsafe { asm!("dsb ishst", "tlbi vmalle1is", "dsb ish", "isb") };
}
pub fn invalidate_page(_: VirtAddr) {
    invalidate()
}

#[cfg(feature = "ktest")]
impl Add<u64> for VirtAddr {
    type Output = Self;
    fn add(self, n: u64) -> Self {
        Self::new(self.as_u64().checked_add(n).unwrap())
    }
}

#[cfg(feature = "ktest")]
impl Sub<u64> for VirtAddr {
    type Output = Self;
    fn sub(self, n: u64) -> Self {
        Self::new(self.as_u64().checked_sub(n).unwrap())
    }
}
#[cfg(feature = "ktest")]
impl VirtAddr {
    pub fn as_mut_ptr<T>(self) -> *mut T {
        self.as_u64() as *mut T
    }
}
