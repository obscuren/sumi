//! No ASIDs yet. Broadcast invalidation includes all online CPUs.
use super::vm::{self, VirtAddr};
use core::ops::Range;

pub fn shootdown(_mask: u64, _range: Range<VirtAddr>) {
    vm::invalidate();
}

#[cfg(feature = "ktest")]
pub fn all_cores() -> u64 {
    u64::MAX >> (64 - super::smp::cores())
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::{
        arch::{
            smp,
            vm::{PageTableFlags, PhysAddr},
        },
        boot,
        ktest::ktest,
        mm::{pmm, vmm},
        sched, time,
    };
    const PAGE_SIZE: u64 = 4096;
    include!("../remap_test.rs");

    use crate::{
        arch::{interrupts, uaccess},
        object::{job::Job, memory::MemoryObject},
    };
    use core::sync::atomic::{
        AtomicU64,
        Ordering::{Acquire, Release},
    };
    static TABLE: AtomicU64 = AtomicU64::new(0);
    static PHASE: AtomicU64 = AtomicU64::new(0);
    const USER: u64 = 0x1000_0000;

    fn wait_for(phase: u64) {
        let start = time::nanos_since_boot();
        while PHASE.load(Acquire) != phase {
            assert!(
                since(start) < 5_000_000_000,
                "TLB probe stalled before phase {phase}"
            );
            core::hint::spin_loop();
        }
    }

    fn probe_user() {
        // Hold TTBR0 constant across the unmap. A scheduler switch invalidates
        // the TLB itself and would conceal a missing remote invalidation.
        interrupts::without_interrupts(|| {
            let original = vm::current();
            let table = vm::PhysFrame::containing_address(PhysAddr::new(TABLE.load(Acquire)));
            // SAFETY: the test owns this tree until join and IRQs are masked.
            unsafe { vm::activate(table) };
            assert_eq!(uaccess::read_u32(USER), Ok(0x12345678));
            PHASE.store(1, Release);
            wait_for(2);
            let result = uaccess::read_u32(USER);
            // SAFETY: this thread has not switched and its original tree remains live.
            unsafe { vm::activate(original) };
            assert_eq!(result, Err(uaccess::Fault));
        });
    }

    ktest!(user_unmap_shoots_down, {
        let job = Job::root();
        let mut space = vmm::AddressSpace::new_user(&job).expect("a root");
        let vmo = MemoryObject::create(&job, PAGE_SIZE).expect("one page");
        vmo.write(0, &0x12345678u32.to_le_bytes()).unwrap();
        let at = VirtAddr::new(USER);
        space.map_object(at, &vmo, vmm::Access::Read).unwrap();
        interrupts::without_interrupts(|| {
            let original = vm::current();
            space.activate();
            TABLE.store(vm::current().start_address().as_u64(), Release);
            // SAFETY: neither address space can be dropped during this switch.
            unsafe { vm::activate(original) };
        });
        PHASE.store(0, Release);
        space.mark_active(all_cores());
        let (_, peer) = me_and_other();
        let id = sched::spawn_kernel_on(peer, probe_user, "tlb-probe").unwrap();
        wait_for(1);
        drop(space.unmap_object(at).unwrap());
        PHASE.store(2, Release);
        assert_eq!(sched::join(id), sched::ExitStatus::Exited(0));
    });

    // ARM broadcasts TLBI in hardware. Synchronize at each round to
    // exercise simultaneous senders without relying on IPI counters.
    static PARTICIPANTS: AtomicU64 = AtomicU64::new(0);
    static ARRIVED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

    fn concurrent_flush() {
        interrupts::without_interrupts(|| {
            let me = super::super::percpu::index() as usize;
            let mask = PARTICIPANTS.load(Acquire);
            assert_ne!(mask & (1 << me), 0);
            let start = time::nanos_since_boot();
            for round in 1..=200 {
                ARRIVED[me].store(round, Release);
                for (i, counter) in ARRIVED.iter().enumerate() {
                    if mask & (1 << i) == 0 {
                        continue;
                    }
                    while counter.load(Acquire) < round {
                        assert!(
                            since(start) < 5_000_000_000,
                            "core {i} missed round {round}"
                        );
                        core::hint::spin_loop();
                    }
                }
                let addr = VirtAddr::new(TEST_PAGE + me as u64 * PAGE_SIZE);
                shootdown(mask, addr..addr + PAGE_SIZE);
            }
        });
    }

    fn flush_together(n: u32) {
        let occupied = sched::occupy_other_cores();
        let here = occupied.core();
        let mut mask = 1u64 << here;
        for i in 1..n {
            mask |= 1 << ((here + i) % 4);
        }
        for counter in &ARRIVED {
            counter.store(0, Release);
        }
        PARTICIPANTS.store(mask, Release);
        let mut ids = alloc::vec::Vec::new();
        for i in 1..n {
            ids.push(sched::spawn_kernel_on((here + i) % 4, concurrent_flush, "tlbi").unwrap());
        }
        concurrent_flush();
        for id in ids {
            assert_eq!(
                sched::join_within(id, 10_000_000_000),
                sched::ExitStatus::Exited(0)
            );
        }
    }

    ktest!(crossed_shootdowns, { flush_together(2) });
    ktest!(contended_shootdowns, { flush_together(4) });
}
