//! Kernel devices and heap use TTBR1. Each process owns its entire TTBR0
//! tree, and the kernel runs with an empty lower half between processes.
use super::uart::UART;
#[cfg(arm_boot_check)]
use crate::mm::pmm;
use core::arch::asm;
#[cfg(arm_boot_check)]
use sumi_abi::Error;

pub(super) const MMIO: usize = 0xffff_d000_0000_0000;
pub(super) fn device(phys: usize) -> usize {
    debug_assert!(phys < 0x4000_0000);
    MMIO + phys
}

#[repr(C, align(4096))]
pub(super) struct Table(pub [u64; 512]);
static mut TABLES: [Table; 4] = [const { Table([0; 512]) }; 4];

/// # Safety
/// Called once by the bootstrap core before enabling interrupts or secondary CPUs.
pub unsafe fn init() {
    // SAFETY: table zero stays empty for TTBR0. The remaining three
    // form a new kernel subtree under a previously unused TTBR1 entry.
    unsafe {
        let mut next = UART as u64 | (1 << 54) | (1 << 53) | (1 << 10) | (7 << 2) | 3;
        let tables = (&raw mut TABLES).cast::<Table>();
        for level in (1..4).rev() {
            let table = tables.add(level);
            let slot = (UART >> (39 - level * 9)) & 511;
            (*table).0[slot] = next;
            next = physical(table as usize) | 3;
        }
        // virt GIC distributor and redistributors. Keep userspace out of MMIO.
        for slot in 64..72 {
            (*tables.add(2)).0[slot] =
                ((slot as u64) << 21) | (1 << 54) | (1 << 53) | (1 << 10) | (7 << 2) | 1;
        }
        // virt highmem=off. The PCI MMIO and ECAM windows end before RAM.
        // Leave the gap around the I/O aperture unmapped.
        for slot in (128..503).chain(504..512) {
            (*tables.add(2)).0[slot] =
                ((slot as u64) << 21) | (1 << 54) | (1 << 53) | (1 << 10) | (7 << 2) | 1;
        }
        let (root, tcr): (u64, u64);
        asm!("mrs {},ttbr1_el1","mrs {},tcr_el1",out(reg)root,out(reg)tcr);
        assert_eq!((tcr >> 16) & 63, 16, "expected 48-bit TTBR1");
        assert_eq!((tcr >> 30) & 3, 2, "expected 4 KiB TTBR1 granule");
        assert_eq!(tcr & (1 << 59), 0, "unsupported 52-bit descriptors");
        let slot = &raw mut (*table_ptr(root & ADDRESS)).0[(MMIO >> 39) & 511];
        assert_eq!(slot.read_volatile() & 1, 0, "occupied kernel MMIO slot");
        asm!("dsb ishst");
        slot.write_volatile(next);
        activate();
    }
}

/// # Safety
/// Runs once per core with interrupts masked after the boot CPU has filled
/// and published the shared upper-half device mappings.
pub unsafe fn activate() {
    unsafe {
        let root = physical((&raw const TABLES) as usize);
        let mut tcr: u64;
        let mut mair: u64;
        asm!("mrs {}, tcr_el1",out(reg)tcr);
        asm!("mrs {}, mair_el1",out(reg)mair);
        // Use the last attribute slot for Device-nGnRnE.
        mair &= !(255 << 56);
        // 48-bit lower VA, 4 KiB granule, inner-shareable WBWA table walks.
        tcr = (tcr & !0xffff) | 0x3510;
        asm!("dsb ishst","msr mair_el1, {mair}","msr ttbr0_el1, {root}",
            "msr tcr_el1, {tcr}","isb","tlbi vmalle1is","dsb ish","isb",
            mair=in(reg)mair,root=in(reg)root,tcr=in(reg)tcr);
    }
}

pub(super) fn physical(address: usize) -> u64 {
    let par: u64;
    // SAFETY: query only the current EL1 translation of a static table.
    unsafe {
        asm!("at s1e1r, {}", "isb", "mrs {}, par_el1",in(reg)address,out(reg)par);
    }
    assert_eq!(par & 1, 0, "unmapped kernel table");
    par & 0x0000_ffff_ffff_f000
}

#[cfg(arm_boot_check)]
pub const PAGE: usize = 4096;
pub(super) unsafe fn switch_root(root: u64) {
    // All user trees currently share ASID 0. No user access between the
    // register update and completion of the broadcast invalidation.
    unsafe {
        asm!("dsb ish","msr ttbr0_el1, {}","isb","tlbi vmalle1is","dsb ish","isb",in(reg)root)
    };
}

pub(super) fn normal_attr(mair: u64) -> u64 {
    (0..8)
        .find(|n| (mair >> (n * 8)) & 255 == 255)
        .expect("normal WB memory")
}

pub(super) const ADDRESS: u64 = 0x0000_ffff_ffff_f000;

fn new_frame() -> u64 {
    let frame = crate::mm::pmm::alloc_frame()
        .expect("kernel mapping: out of frames")
        .as_u64();
    assert_eq!(frame & !ADDRESS, 0);
    frame
}

pub(super) fn table_ptr(phys: u64) -> *mut Table {
    (crate::boot::hhdm_offset() + phys) as *mut Table
}

fn new_table() -> u64 {
    let frame = new_frame();
    // SAFETY: unshared PMM frame, fully initialized before publication.
    unsafe { table_ptr(frame).write(Table([0; 512])) };
    frame
}

/// Install the heap in an unused upper-half L0 slot. Build the subtree
/// privately, so even speculative walks cannot see partially filled tables.
///
/// # Safety
/// Called once on the BSP after PMM initialization and before AP handoff.
/// The Limine TTBR1 root and this subtree stay reserved for the kernel.
pub(crate) unsafe fn map_heap() {
    use crate::mm::heap::{HEAP_SIZE, HEAP_START};
    let (tcr, root, mair): (u64, u64, u64);
    unsafe {
        asm!("mrs {},tcr_el1","mrs {},ttbr1_el1","mrs {},mair_el1",
             out(reg)tcr, out(reg)root, out(reg)mair, options(nostack));
    }
    assert_eq!((tcr >> 16) & 63, 16, "expected 48-bit TTBR1");
    assert_eq!((tcr >> 30) & 3, 2, "expected 4 KiB TTBR1 granule");
    assert_eq!(tcr & (1 << 59), 0, "unsupported 52-bit descriptors");
    let attr = normal_attr(mair);
    let flags = (1 << 54) | (1 << 53) | (1 << 10) | (3 << 8) | (attr << 2) | 3;
    const _: () = assert!(
        HEAP_START.is_multiple_of(1 << 30)
            && HEAP_SIZE <= 1 << 30
            && HEAP_SIZE.is_multiple_of(1 << 21)
    );
    // SAFETY: Limine's root is accessible through its direct map. All writes
    // below target fresh pages or a previously invalid root descriptor.
    unsafe {
        let l0 = table_ptr(root & ADDRESS);
        let slot = &raw mut (*l0).0[((HEAP_START >> 39) & 511) as usize];
        assert_eq!(slot.read_volatile() & 1, 0, "occupied kernel heap slot");
        let l1 = new_table();
        let l2 = new_table();
        (*table_ptr(l1)).0[((HEAP_START >> 30) & 511) as usize] = l2 | 3;
        for i in 0..(HEAP_SIZE >> 21) as usize {
            let l3 = new_table();
            (*table_ptr(l2)).0[i] = l3 | 3;
            for entry in &mut (*table_ptr(l3)).0 {
                *entry = new_frame() | flags;
            }
        }
        asm!("dsb ishst");
        slot.write_volatile(l1 | 3);
        asm!("dsb ishst", "tlbi vmalle1is", "dsb ish", "isb");
    }
}

/// Ask the MMU itself, so stale translations also fail the check.
#[cfg(arm_boot_check)]
fn user_translation(va: usize, write: bool) -> Option<u64> {
    let par: u64;
    // SAFETY: privileged translation probes perform no access to the page.
    unsafe {
        if write {
            asm!("at s1e0w, {}",in(reg)va);
        } else {
            asm!("at s1e0r, {}",in(reg)va);
        }
        asm!("isb","mrs {},par_el1",out(reg)par);
    }
    (par & 1 == 0).then_some(par & ADDRESS)
}

/// Check real EL0 translations through two independent shared VMM roots.
#[cfg(arm_boot_check)]
pub fn check() {
    use super::vm::{PageTableFlags as Flags, VirtAddr};
    use crate::{
        mm::vmm::{self, AddressSpace},
        object::job::Job,
    };
    let free = pmm::free_frames();
    let job = Job::root();
    let usage = job.usage();
    let va = sumi_abi::layout::IMAGE_BASE;
    let flags = Flags::PRESENT | Flags::USER_ACCESSIBLE | Flags::WRITABLE | Flags::NO_EXECUTE;
    {
        let mut first = AddressSpace::new_user(&job).unwrap();
        let mut second = AddressSpace::new_user(&job).unwrap();
        let a = first.map_new(VirtAddr::new(va), flags).unwrap().as_u64();
        let b = second.map_new(VirtAddr::new(va), flags).unwrap().as_u64();
        assert_ne!(a, b);
        assert!(first.map_new(VirtAddr::new(va), flags).is_err());
        let addr = va as usize;
        // SAFETY: BSP only, both roots outlive every switch. No timer running yet.
        super::interrupts::without_interrupts(|| unsafe {
            vmm::switch_to(None, Some(first.root()));
            assert_eq!(user_translation(addr, true), Some(a));
            assert_eq!(user_translation(UART, false), None);
            assert_eq!(user_translation(device(UART), false), None);
            assert_eq!(user_translation(addr + PAGE, false), None);
            assert_eq!(first.protect_range(va, 8192), Err(Error::Invalid));
            assert_eq!(first.protect_range(va, u64::MAX), Err(Error::Invalid));
            assert_eq!(user_translation(addr, true), Some(a));
            first.protect_range(va, 4096).unwrap();
            assert_eq!(user_translation(addr, true), None);
            assert_eq!(user_translation(addr, false), Some(a));
            vmm::switch_to(Some(first.root()), Some(second.root()));
            assert_eq!(user_translation(addr, true), Some(b));
            vmm::switch_to(Some(second.root()), None);
            assert_eq!(user_translation(addr, false), None);
        });
    }
    assert_eq!(free, pmm::free_frames());
    assert_eq!(usage, job.usage());
}
