//! Guarded kernel stacks: each slot is an unmapped 4 KiB guard page below 64 KiB of stack.
//!
//! An overflow faults when it touches the guard page. That catches running off the end one
//! push or one frame at a time (Rust probes frames larger than a page on this target), but not
//! a single access more than a page below the stack pointer, which can land in the stack of the
//! slot below. The fault itself is a #PF that cannot be delivered on the same stack, so it
//! escalates to a #DF, which runs on its own IST stack and panics.

use alloc::vec::Vec;

use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

use crate::arch::x86_64::tlb;
use crate::mm::{pmm, vmm};
use crate::sync::IrqSpinLock;

const WINDOW_BASE: u64 = 0xFFFF_E800_0000_0000;
/// End of the window: the next PML4 slot (512 GiB).
const WINDOW_END: u64 = 0xFFFF_F000_0000_0000;
const PAGE_SIZE: u64 = 4096;
const GUARD_SIZE: u64 = PAGE_SIZE;
pub const STACK_SIZE: u64 = 64 << 10;
/// Pages of a stack.
const STACK_PAGES: usize = (STACK_SIZE / PAGE_SIZE) as usize;
const SLOT_SIZE: u64 = GUARD_SIZE + STACK_SIZE;

/// A mapped kernel stack. Only [`alloc`] creates one, so [`free`] can never be handed a forged
/// address. Nothing here stops freeing a stack that is still in use (a thread running on it):
/// the owner frees it only once nothing runs on it any more.
pub struct KernelStack {
    top: VirtAddr,
}

impl KernelStack {
    /// The initial stack pointer (stacks grow down).
    pub fn top(&self) -> VirtAddr {
        self.top
    }
}

struct Slots {
    /// First never-used slot index.
    next: u64,
    /// Freed slot indices, reused first. Its capacity is never below `next`, reserved in
    /// [`alloc`] before a fresh slot is handed out, so a push of a freed slot never grows it: a
    /// push that grew it would be an infallible kernel block above a page (8 bytes a slot) that
    /// a fragmented heap could fail, and any job can drive it by creating and exiting threads.
    free: Vec<u64>,
}

impl Slots {
    /// Takes back a slot handed out by [`alloc`]; never allocates (see `free`).
    fn put_back(&mut self, slot: u64) {
        assert!(
            self.free.len() < self.free.capacity(),
            "kstack: free list not reserved for slot {slot}"
        );
        self.free.push(slot);
    }
}

static SLOTS: IrqSpinLock<Slots> = IrqSpinLock::new(Slots {
    next: 0,
    free: Vec::new(),
});

fn slot_base(slot: u64) -> u64 {
    WINDOW_BASE + slot * SLOT_SIZE
}

/// Allocates and maps a kernel stack. `None` if the window or physical memory ran out; nothing
/// stays allocated then.
pub fn alloc() -> Option<KernelStack> {
    let slot = {
        let mut s = SLOTS.lock();
        match s.free.pop() {
            Some(slot) => slot,
            None if slot_base(s.next) + GUARD_SIZE + STACK_SIZE <= WINDOW_END => {
                // Room in the free list for every slot handed out, this one included, before
                // it is handed out. The kernel's list, whoever asks: never charged to a scope's
                // job. Fallible: a fragmented heap fails this alloc, not a later free.
                let need = (s.next as usize + 1).saturating_sub(s.free.len());
                crate::mm::heap::for_kernel(|| s.free.try_reserve(need)).ok()?;
                let slot = s.next;
                s.next += 1;
                slot
            }
            None => return None,
        }
    };
    let bottom = slot_base(slot) + GUARD_SIZE;
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    let mut mapped = 0;
    {
        let mut k = vmm::kernel().lock();
        for off in (0..STACK_SIZE).step_by(PAGE_SIZE as usize) {
            let Some(frame) = pmm::alloc_frame() else {
                break;
            };
            if k.map(VirtAddr::new(bottom + off), frame, flags).is_err() {
                // Out of frames for a page table (the slot's pages are never mapped twice).
                pmm::free_frame(frame);
                break;
            }
            mapped += PAGE_SIZE;
        }
        if mapped < STACK_SIZE {
            // Roll back: give back the pages mapped so far, then the slot. No shootdown: they
            // were mapped a moment ago by this core alone and never used, and no other code
            // has their addresses, so no other core has translated them. (The local flush in
            // `unmap` covers this core.)
            for off in (0..mapped).step_by(PAGE_SIZE as usize) {
                let frame = k
                    .unmap(VirtAddr::new(bottom + off))
                    .expect("kstack: stack page not mapped");
                pmm::free_frame(frame);
            }
        }
    }
    if mapped < STACK_SIZE {
        SLOTS.lock().put_back(slot);
        return None;
    }
    Some(KernelStack {
        top: VirtAddr::new(bottom + STACK_SIZE),
    })
}

/// Whether `addr` lies in the kernel-stack window (in a stack or a guard page).
#[cfg(feature = "ktest")]
pub fn in_window(addr: VirtAddr) -> bool {
    (WINDOW_BASE..WINDOW_END).contains(&addr.as_u64())
}

/// Unmaps a kernel stack, returns its frames and makes its slot reusable. The stack is unmapped
/// under the kernel address space's lock, which is released before every core is shot down
/// (`tlb::shootdown` waits with interrupts on); only then do the frames and the slot go back,
/// so no core still reaches them through a stale translation. Call with interrupts on and no
/// `IrqSpinLock` held (`tlb::shootdown` asserts it): so is the last reference to a thread
/// that owns a stack dropped (see `Thread`'s `Drop`).
pub fn free(stack: KernelStack) {
    let top = stack.top.as_u64();
    assert!(
        (WINDOW_BASE + SLOT_SIZE..=WINDOW_END).contains(&top)
            && (top - WINDOW_BASE).is_multiple_of(SLOT_SIZE),
        "kstack: free of a foreign stack {top:#x}"
    );
    let slot = (top - WINDOW_BASE) / SLOT_SIZE - 1;
    let bottom = top - STACK_SIZE;
    let mut frames = [PhysAddr::zero(); STACK_PAGES];
    {
        let mut k = vmm::kernel().lock();
        for (i, frame) in frames.iter_mut().enumerate() {
            *frame = k
                .unmap(VirtAddr::new(bottom + i as u64 * PAGE_SIZE))
                .expect("kstack: stack page not mapped");
        }
    }
    tlb::shootdown(tlb::all_cores(), VirtAddr::new(bottom)..VirtAddr::new(top));
    for frame in frames {
        pmm::free_frame(frame);
    }
    SLOTS.lock().put_back(slot);
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::mm::{pmm, vmm};

    ktest!(kstack_guard_is_unmapped, {
        // Warm up once so the window's intermediate page tables exist and are not counted.
        free(alloc().expect("a stack"));
        let before = pmm::free_frames();
        let s = alloc().expect("a stack");
        let top = s.top();
        let k = vmm::kernel();
        assert!(
            k.lock().translate(top - STACK_SIZE - 1).is_none(),
            "guard page is mapped"
        );
        assert!(
            k.lock().translate(top - 8u64).is_some(),
            "stack top is not mapped"
        );
        free(s);
        assert_eq!(pmm::free_frames(), before);
        // The slot is reused.
        let again = alloc().expect("a stack");
        assert_eq!(again.top(), top);
        free(again);
    });

    ktest!(kstack_free_list_reserved_up_front, {
        // Every slot ever handed out has room in the free list before it is handed out, so
        // freeing a stack never allocates. Takes a few fresh slots (bounded: a free list left
        // long by an earlier test is not drained), then frees them all.
        let state = || {
            let s = SLOTS.lock();
            (s.next, s.free.capacity(), s.free.as_ptr() as usize)
        };
        let mut stacks = Vec::new();
        let mut fresh = 0;
        while fresh < 3 && stacks.len() < 64 {
            let before = state().0;
            stacks.push(alloc().expect("a stack"));
            if state().0 > before {
                fresh += 1;
            }
        }
        let (next, capacity, list) = state();
        assert!(
            capacity as u64 >= next,
            "free list holds {capacity} of the {next} slots handed out"
        );
        for s in stacks {
            free(s);
        }
        assert_eq!(state(), (next, capacity, list), "a free grew the list");
    });

    ktest!(kstack_alloc_reports_exhaustion, {
        use alloc::vec::Vec;
        // Exhausts physical memory once, so that the page tables of every slot used exist (they
        // are never freed), and frees everything again.
        fn exhaust() -> usize {
            let mut stacks = Vec::new();
            while let Some(s) = alloc() {
                stacks.push(s);
            }
            let n = stacks.len();
            assert!(n > 0, "no stack could be allocated");
            assert!(alloc().is_none(), "a failed alloc must keep failing");
            for s in stacks {
                free(s);
            }
            n
        }
        let first = exhaust();
        let before = pmm::free_frames();
        assert_eq!(exhaust(), first, "a failed alloc leaked a slot");
        assert_eq!(pmm::free_frames(), before);
        // Everything works again.
        free(alloc().expect("a stack after exhaustion"));
    });
}
